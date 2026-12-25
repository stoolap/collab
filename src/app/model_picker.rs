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

//! The person's pick of a member's model and effort, the providers' state and the picks kept.

use super::*;
use crate::harness::others::endpoint;
use crate::harness::{NoSpeed, Speed};
use std::path::PathBuf;

#[cfg(test)]
mod tests;

pub(crate) const EXTERNAL_STATUS: &str = "status:antigravity";
pub(super) const MODEL_UNKNOWN: &str = "Its model is not known before its first turn. Pick one with /model first.";

/// Why Antigravity's models could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExternalError {
    NotInstalled,
    Stopped,
    TimedOut,
    NoList,
    NotStarted,
}

impl ExternalError {
    /// The dim row of a state that is no failure: the person has no agy, or
    /// stopped the query.
    fn row(self) -> Option<&'static str> {
        match self {
            Self::NotInstalled => Some("Antigravity: agy is not installed"),
            Self::Stopped => Some("Antigravity: model query stopped"),
            Self::TimedOut | Self::NoList | Self::NotStarted => None,
        }
    }

    /// The notice of a failure: what happened, what to do, the technical line.
    fn notice(self) -> Option<[&'static str; 3]> {
        let (next, detail) = match self {
            Self::NotInstalled | Self::Stopped => return None,
            Self::TimedOut => ("Open this list again.", "model query · timed out"),
            Self::NoList => ("Run `agy` in a terminal to check that it works, then open this list again.", "model query · no model list"),
            Self::NotStarted => ("Open this list again. If this happens again, restart Collab.", "model query · did not start"),
        };
        Some(["Collab could not read Antigravity's models", next, detail])
    }
}

struct Choice {
    member: usize,
    name: String,
    from: Option<String>,
    model: String,
    checked: String,
    check: other_endpoints::ToolCheck,
}

/// What the model picker keeps of the providers' sign-in and catalog.
#[derive(Default)]
pub(crate) struct State {
    others: Vec<(String, endpoint::Model)>,
    others_home: Option<PathBuf>,
    choice: Option<Choice>,
    pub(super) api_stamp: Option<(std::time::SystemTime, u64)>,
    pub(super) api_catalog: Option<Vec<String>>,
    pub(super) external_models: Option<Vec<String>>,
    /// Why the last finished query failed; kept while the next one runs.
    pub(super) external_error: Option<ExternalError>,
    pub(super) external_job: Option<Arc<AtomicBool>>,
    pub(super) external_worker: Option<thread::JoinHandle<()>>,
    /// Whose the kept sign-in was as last read (`account` of Provider).
    pub(super) sign_who: Option<String>,
    /// /logout asked to confirm: for which provider, until when a second
    /// /logout of it signs out.
    pub(super) logout_ask: Option<(Provider, Instant)>,
    /// A sign-out is under way: the OpenAI members count as signed out
    /// already, so no turn starts before it ends.
    pub(super) logging_out: bool,
    /// The members moved off the codex wrapper whose model the plan's
    /// list is yet to check, as `Paths::openai_fit` keeps them.
    pub(super) openai_fit: Vec<String>,
}

impl Drop for State {
    fn drop(&mut self) {
        self.stop_external_models();
        if let Some(worker) = self.external_worker.take() {
            let _ = worker.join();
        }
    }
}

impl State {
    pub(super) fn stop_external_models(&self) {
        if let Some(job) = &self.external_job {
            job.store(true, Ordering::Release);
        }
    }
}

impl App {
    pub(super) fn refresh_others(&mut self) {
        if let Ok(home) = crate::platform::paths::collab_home() {
            self.read_others(&home);
        }
    }

    pub(super) fn read_others(&mut self, home: &Path) {
        self.picker.others_home = Some(home.to_owned());
        self.picker.others = endpoint::list(home)
            .into_iter()
            .filter_map(|(name, entry)| entry.ok().map(|e| (name, e.models)))
            .flat_map(|(name, models)| models.into_iter().map(move |m| (endpoint::member_model(&name, &m.id), m)))
            .collect();
    }

    fn others_model(&self, model: &str) -> Option<&endpoint::Model> {
        self.picker.others.iter().find(|(id, _)| id == model).map(|(_, row)| row)
    }

    pub(super) fn has_tool_check(&self) -> bool {
        self.picker.choice.is_some()
    }

    pub(super) fn cancel_model_choice(&mut self, member: Option<usize>) {
        if self.picker.choice.as_ref().is_some_and(|choice| member.is_none_or(|i| choice.member == i)) {
            self.picker.choice = None;
        }
    }

    pub(super) fn poll_model_choice(&mut self) {
        let Some(result) = self.picker.choice.as_ref().and_then(|choice| choice.check.poll()) else { return };
        let Some(choice) = self.picker.choice.take() else { return };
        if let Ok(value) = result
            && let Some((_, row)) = self.picker.others.iter_mut().find(|(id, _)| *id == choice.checked)
        {
            row.tools = Some(value);
        }
        if self.agents.get(choice.member).is_some_and(|a| !a.removed && a.name == choice.name && a.model == choice.from) {
            match result {
                Ok(false) => self.info(other_endpoints::NO_TOOLS.into()),
                Err(reason) => self.error(reason),
                Ok(true) => {}
            }
            self.set_model(choice.member, &choice.model);
        }
    }

    pub(super) fn knows_picker_model(&self, model: &str) -> bool {
        if model.starts_with(endpoint::PREFIX) { self.others_model(model).is_some() } else { self.knows_model(model) }
    }

    pub(crate) fn other_model_facts(&self, member: &Agent) -> impl Iterator<Item = String> + use<> {
        let others = member.harness == harness::Kind::Others;
        let model = member.model.as_deref().or(self.opts.model.as_deref()).filter(|_| others).and_then(|m| self.others_model(m));
        let window = model.map(|row| match (row.window, row.window_set, member.window) {
            (None, None, _) => "Context window: 32k (assumed). The endpoint did not report a window. Set it in /login others.".into(),
            (Some(n), _, 0) => format!("Context window: {n} (from the endpoint)"),
            (None, Some(n), 0) => format!("Context window: {n}"),
            _ => String::new(),
        });
        window.filter(|w| !w.is_empty()).into_iter().chain(others.then(|| "This member cannot use MCP tools or read images.".into()))
    }

    pub(crate) fn other_switch_note(&self, i: usize, to: &str) -> Option<String> {
        let default = self.opts.model.as_deref();
        let from = self.agents[i].model.as_deref().or(default)?;
        let to = if to == "default" { default? } else { to };
        let (name, _) = endpoint::split_model(from)?;
        (endpoint::split_model(to).is_some() && harness::new_conversation(Some(from), Some(to)))
            .then(|| format!("Starts a new conversation: the current one stays with {name}."))
    }

    pub(super) fn choose_model(&mut self, i: usize, model: &str) {
        if self.picker.choice.as_ref().is_some_and(|c| c.member == i && c.model == model) {
            return;
        }
        self.cancel_model_choice(None);
        let Some(a) = self.agents.get(i).filter(|a| !a.removed) else { return };
        let checked = if model == "default" { self.opts.model.as_deref().unwrap_or(model) } else { model };
        if let Some(row) = self.others_model(checked) {
            if matches!(a.status, Status::Working | Status::Asking)
                && harness::new_conversation(a.model.as_deref().or(self.opts.model.as_deref()), Some(checked))
            {
                return self.set_model(i, model);
            }
            match row.tools {
                Some(true) => {}
                Some(false) => self.info(other_endpoints::NO_TOOLS.into()),
                None => {
                    let Some(home) = self.picker.others_home.clone() else { return };
                    let check = other_endpoints::ToolCheck::start(home, checked);
                    match check {
                        Ok(check) => {
                            self.picker.choice =
                                Some(Choice { member: i, name: a.name.clone(), from: a.model.clone(), model: model.into(), checked: checked.into(), check });
                            let note = format!("Checking tool calls for {checked}… Esc or /stop cancels.");
                            return self.info(note);
                        }
                        Err(reason) => self.error(reason),
                    }
                }
            }
        }
        self.set_model(i, model);
    }

    pub(super) fn query_external_models(&mut self) {
        // a test that opens a picker does not run the person's own agy
        let exe = cfg!(test).then(|| std::ffi::OsStr::new("agy-of-no-test").into());
        self.query_external_models_from(exe);
    }

    #[cfg(all(test, unix))]
    pub(super) fn query_external_models_with(&mut self, exe: std::borrow::Cow<'static, std::ffi::OsStr>) {
        self.query_external_models_from(Some(exe));
    }

    fn query_external_models_from(&mut self, exe: Option<std::borrow::Cow<'static, std::ffi::OsStr>>) {
        let Some(tx) = self.tx.clone().filter(|_| self.picker.external_job.is_none()) else { return };
        let stop = Arc::new(AtomicBool::new(false));
        self.picker.external_job = Some(stop.clone());
        let worker = crate::platform::log::spawn(thread::Builder::new().name("model-catalog".into()), move || {
            let result = harness::provider::antigravity_catalog(exe.as_deref(), &stop).map_err(|e| match e.kind() {
                io::ErrorKind::NotFound => ExternalError::NotInstalled,
                io::ErrorKind::Interrupted => ExternalError::Stopped,
                io::ErrorKind::TimedOut => ExternalError::TimedOut,
                _ => ExternalError::NoList,
            });
            let _ = tx.send(Ev::ExternalModels(stop, result));
        });
        match worker {
            Ok(worker) => self.picker.external_worker = Some(worker),
            Err(_) => {
                self.picker.external_job = None;
                self.picker.external_error = Some(ExternalError::NotStarted);
            }
        }
    }

    pub(super) fn external_models_ready(&mut self, job: Arc<AtomicBool>, result: Result<Vec<String>, ExternalError>) {
        if self.picker.external_job.as_ref().is_some_and(|current| Arc::ptr_eq(current, &job)) {
            let panel = self.panel.filter(|(panel, _)| !self.tern && matches!(panel, Panel::Model(_) | Panel::Members));
            let picked = panel.and_then(|(_, at)| self.picker_models().nth(at as usize).map(|(model, _)| model));
            self.picker.external_job = None;
            if let Some(worker) = self.picker.external_worker.take() {
                let _ = worker.join();
            }
            let result = if job.load(Ordering::Acquire) { Err(ExternalError::Stopped) } else { result };
            match result {
                Ok(models) => {
                    self.picker.external_models = Some(models);
                    self.picker.external_error = None;
                }
                Err(why) => {
                    self.picker.external_error = Some(why);
                }
            }
            if let Some((panel, _)) = panel {
                let at = picked.and_then(|picked| self.picker_models().position(|(model, _)| model == picked));
                let at = at.map(|at| at as u16).unwrap_or_else(|| match panel {
                    Panel::Model(i) => self.picker_at(self.agents[i].model.as_deref().unwrap_or("default")),
                    _ => self.members_at(),
                });
                self.panel = Some((panel, at));
            }
        }
    }

    pub(super) fn open_models(&mut self) -> Option<(Panel, u16)> {
        self.refresh_others();
        self.query_external_models();
        Some((Panel::Members, self.members_at()))
    }

    /// Takes a member out: its process stops and its claimed tasks reopen.
    /// /rewind @name: its points to rewind to, newest first (tern: a
    /// picker); /rewind @name N goes back to the Nth, its conversation
    /// forked just before that message. Files are not rewound.
    /// /model @name [MODEL]: a member's model, switched at once (its
    /// next turn on it) and kept for its next process; none: tern's picker,
    /// or what it runs on and the choices.
    pub(super) fn model(&mut self, rest: &str) {
        self.sign_read();
        let mut words = rest.split_whitespace();
        let name = words.next().unwrap_or_default().trim_start_matches('@');
        let Some(i) = agents::find(&self.agents, name).filter(|&i| !self.agents[i].removed) else {
            return self.command_reply(format!("/model @name MODEL: one of {}", models_shown(true)));
        };
        match words.next() {
            // the picker, on both screens; the terminal's on the one it runs on
            None => {
                self.refresh_others();
                self.sign_read();
                self.query_external_models();
                let on = self.agents[i].model.as_deref().unwrap_or("default");
                let at = if self.tern { 0 } else { self.picker_at(on) };
                self.panel = Some((Panel::Model(i), at));
            }
            Some(m) if m.starts_with(endpoint::PREFIX) => {
                self.refresh_others();
                if self.knows_picker_model(m) {
                    self.choose_model(i, m);
                } else {
                    self.error(format!("No saved model {m}. Run /login others to see your endpoints."));
                }
            }
            Some(m) if self.knows_model(m) => self.choose_model(i, m),
            Some(m) if let Some(provider) = sign_in_choice(m) => self.open_sign_in(provider),
            Some(m) => {
                // Signed-out catalogs have no OpenAI rows, but an explicit
                // request still needs the sign-in refusal, not "unknown model".
                if self.check_model_sign_in(i, Provider::for_model(m)) {
                    self.command_reply(format!("/model @{name} {m}: not one of {}", models_shown(true)));
                }
            }
        }
    }

    /// What member `i` runs on: the model its process said, else the one it
    /// starts on.
    pub(crate) fn model_of(&self, i: usize) -> String {
        let a = &self.agents[i];
        let m = match a.init.as_ref().filter(|x| !x.model.is_empty()) {
            Some(x) => x.model.clone(),
            None => a.model.clone().or(self.opts.model.clone()).unwrap_or_else(|| "Claude Code's default".into()),
        };
        // company/model, as the pickers' rows
        if m.contains('/') || m.contains(' ') { m } else { format!("{}{m}", a.harness.features().prefix) }
    }

    pub(crate) fn model_picker_hint(&self, i: usize) -> String {
        let mut text = format!("Runs on {}; a switch starts its prompt cache cold", self.model_of(i));
        if let Some(why) = unlisted() {
            text.push_str("; ");
            text.push_str(why);
        }
        let a = &self.agents[i];
        if a.harness.features().mode.is_some() {
            let mode = a.mode(&self.opts);
            text.push_str("; permissions: ");
            text.push_str(mode);
        }
        text
    }

    /// Whether `provider`'s model waits on a sign-in: no API key's catalog
    /// and no usable sign-in.
    pub(super) fn needs_sign_in(&self, provider: Provider) -> bool {
        self.picker.api_catalog.is_none() && matches!(provider.ready(), Ok(false))
    }

    /// A command other than /logout between two /logouts: the second asks again.
    pub(super) fn command_ran(&mut self, cmd: &str) {
        if cmd != "/logout" {
            self.picker.logout_ask = None;
        }
    }

    /// Check local sign-in state before changing a model or moving its thread.
    fn check_model_sign_in(&mut self, i: usize, provider: Option<Provider>) -> bool {
        let Some(provider) = provider else { return true };
        let ready = provider.ready();
        let a = &self.agents[i];
        if a.harness == harness::Kind::Wrapper && !matches!(ready, Ok(true)) {
            let reason = if ready.is_err() { "Cannot read the ChatGPT sign-in." } else { "No usable ChatGPT sign-in." };
            self.error(format!("@{} stays on the Codex wrapper. {reason} Run `collab login {}`.", a.name, provider.command()));
            return false;
        }
        if self.picker.api_catalog.is_none() && matches!(ready, Ok(false)) {
            self.open_sign_in(provider);
            return false;
        }
        true
    }

    /// Member `i` switches to `m`; "default" follows the group's model.
    pub(crate) fn set_model(&mut self, i: usize, m: &str) {
        self.sign_read();
        let m = typed(m);
        let m = m.as_str();
        let own = (m != "default").then_some(m);
        // The sign-in check must precede even the archival of older OpenAI turns.
        let provider = own.or(self.opts.model.as_deref()).and_then(Provider::for_model);
        if !self.check_model_sign_in(i, provider) {
            return;
        }
        let a = &mut self.agents[i];
        let name = a.name.clone();
        let default = self.opts.model.as_deref();
        // another company's model is another program, another endpoint
        // another server: a new conversation
        let to = harness::Kind::of(own.or(default));
        let moves = harness::new_conversation(a.model.as_deref().or(default), own.or(default));
        // a codex thread goes on. Codex owns it: OpenAI rows kept
        // under its name, from a move back, are older than it, and move to a
        // name of their own first, so the OpenAI start reads the thread
        // again with what codex added. A cut after it changes nothing: the
        // member is still on codex
        let thread = moves && a.thread_moves(to);
        let runs_in_collab = to.features().records_requests;
        if thread && runs_in_collab && !matches!(a.status, agents::Status::Working | agents::Status::Asking) {
            let from = a.session.clone().unwrap_or_default();
            if let Err(e) = self.openai_aside(&from) {
                return self.error(format!("could not switch @{name}'s model: its old turns run in collab could not be kept aside: {e}"));
            }
        }
        let a = &mut self.agents[i];
        let idle = !matches!(a.status, agents::Status::Working | agents::Status::Asking);
        // the kept session is the other program's or endpoint's: forgotten
        // before the move, so no start takes it to `to`; not forgotten, no move
        if moves
            && !thread
            && idle
            && let Err(e) = self.hub.write(|s| s.forget_session(&name))
        {
            return self.error(format!("could not switch @{name}'s model: could not forget its session: {e}"));
        }
        let a = &mut self.agents[i];
        let (before, different) = (a.model.clone(), a.model.as_deref().or(default) != own.or(default));
        let changed = a.set_model(own.map(str::to_owned), default);
        if changed.is_ok() && different {
            self.hub.api_spend.model_changed(&name);
        }
        let api_model = (changed.is_ok() && self.picker.api_catalog.is_some()).then(|| own.or(default).map(str::to_owned)).flatten();
        // what it goes back to when the move is not kept
        let back = (changed.is_ok() && moves && !thread).then(|| (before, self.opts.model.clone()));
        match changed {
            Ok(()) => {
                let what = match () {
                    () if thread && runs_in_collab => "it goes on with its codex thread",
                    () if thread => "it goes on with its codex thread. Its turns run in collab stay saved, but the codex thread does not have them",
                    () if moves => "it starts a new conversation there",
                    () => "its prompt cache starts cold",
                };
                let mut said = format!("@{name} now runs on {}; {what}", shown(m));
                if let Some(off) = self.unfit_speed(i, different) {
                    said.push_str(&format!(". {off}"));
                }
                self.command_reply(said);
            }
            Err(e) => self.error(format!("could not switch @{name}'s model: {e}")),
        }
        if let Err(e) = self.paths.keep_picks(self.agents.iter().map(|a| a.pick(&a.name))) {
            // a restart that reads the model before the move would take a
            // session begun on the new one to it: it goes back, on a new
            // conversation. A pick written, its old file left, stays
            let kept = self.paths.picks(&name).0;
            let mut stays = String::new();
            if let Some((before, default)) = back.filter(|_| kept != self.agents[i].model)
                && self.agents[i].set_model(before.clone(), default.as_deref()).is_ok()
            {
                stays = format!(". @{name} stays on {}; it starts a new conversation there", before.or(default).as_deref().unwrap_or("default"));
            }
            self.error(format!("could not keep @{name}'s model for the next start: {e}{stays}"));
        }
        self.tell_pays();
        self.warn_api_window(api_model.as_deref());
        self.sync_efforts();
        // off a signed-out provider it may work, and be picked, again
        self.sign_state();
    }

    /// Puts the OpenAI rows kept under codex thread `from` under a name of
    /// their own: codex owns the thread, so they are older than it, and a
    /// OpenAI start reads the thread again. With none, nothing.
    fn openai_aside(&self, from: &str) -> stoolap::Result<()> {
        let to = Provider::group_account().aside_session(from);
        self.hub.write(|s| s.openai_move(from, &to))
    }

    /// Keeps `--model` as the pick of each member with none, as /model
    /// keeps one: a start without it then finds the member's platform
    /// and session, not Claude Code's.
    pub(super) fn keep_start_model(&mut self) {
        let Some(model) = self.opts.model.clone() else { return };
        let mut changed = false;
        for a in self.agents.iter_mut().filter(|a| a.model.is_none()) {
            a.model = Some(model.clone());
            changed = true;
        }
        if changed && let Err(e) = self.kept_picks() {
            self.error(format!("could not keep --model {model}: {e}. A start without --model runs these members on Claude Code."));
        }
    }

    /// Moves each member on the codex wrapper to OpenAI, with its thread,
    /// before any starts: signed in or not, as the wrapper
    /// starts no more. Its tasks, role, spend and what waits for it stay;
    /// its first OpenAI start reads the thread once. One on the
    /// group's model (`--model`) with a codex thread gets the OpenAI one
    /// as its own: the next start's `--model` is the wrapper's again.
    /// None starts before the move is kept, so a second
    /// start finds none; a cut before that does it again, with nothing
    /// left to put aside.
    pub(super) fn move_to_openai(&mut self) {
        let old = self.opts.model.clone();
        let new = old.as_deref().map(|m| crate::model_names::openai_of(m).into_owned());
        self.opts.model = new.clone();
        // (member, its model before, the line that says the move)
        let mut moved: Vec<(usize, Option<String>, String)> = Vec::new();
        let mut stays = false;
        for i in 0..self.agents.len() {
            let a = &self.agents[i];
            let Some(from) = a.model.clone().or(old.clone()).filter(|m| harness::Kind::of(Some(m)) == harness::Kind::Wrapper) else { continue };
            let to = crate::model_names::openai_of(&from).into_owned();
            let (name, thread) = (a.name.clone(), a.thread_moves(harness::Kind::of(Some(&to))));
            // never on the wrapper: it follows the group's model as it is
            if a.model.is_none() && !thread {
                self.agents[i].harness = harness::Kind::of(new.as_deref());
                continue;
            }
            if thread && let Err(e) = self.openai_aside(a.session.as_deref().unwrap_or_default()) {
                // on OpenAI it would go on with those turns, not its
                // thread: the wrapper's model, its own and kept, starts
                // not; the next start puts them aside
                let a = &mut self.agents[i];
                (a.model, a.harness, stays) = (Some(from.clone()), harness::Kind::Wrapper, true);
                self.error(format!(
                    "@{name} stays on the codex wrapper and does not start: its old turns run in collab could not be kept aside: {e}. Restart collab to try again."
                ));
                continue;
            }
            let a = &mut self.agents[i];
            let before = a.model.clone();
            // from the wrapper's model, its own or the group's
            a.model = Some(from.clone());
            if let Err(e) = a.set_model(Some(to.clone()), new.as_deref()) {
                self.error(format!("could not move @{name} to {to}: {e}"));
                continue;
            }
            let goes_on = if thread { " It continues its codex thread." } else { "" };
            moved.push((i, before, format!("@{name} ran on the codex wrapper. It now runs on {to} in collab.{goes_on}")));
        }
        self.picker.openai_fit = self.paths.openai_fit();
        if moved.is_empty() {
            if stays {
                self.keep_picks();
            }
            return self.fit_openai();
        }
        // the plan's list checks their models once, after a restart too:
        // kept before the move is
        let mut fit = self.picker.openai_fit.clone();
        fit.extend(moved.iter().map(|(i, ..)| self.agents[*i].name.clone()).filter(|n| !self.picker.openai_fit.contains(n)));
        if let Err(e) = self.paths.keep_openai_fit(&fit).and_then(|()| self.kept_picks()) {
            // not kept: on OpenAI now, the next start would put its new
            // turns aside; it stays on the wrapper, which starts not
            let names: Vec<String> = moved.iter().map(|(i, ..)| format!("@{}", self.agents[*i].name)).collect();
            for (i, before, _) in moved {
                let a = &mut self.agents[i];
                a.model = Some(before.unwrap_or_else(|| old.clone().unwrap_or_default()));
                a.harness = harness::Kind::Wrapper;
            }
            return self.error(format!(
                "could not keep the move of {} off the codex wrapper: {e}. They do not start. Make {} writable, then restart collab.",
                names.join(", "),
                self.paths.data.display()
            ));
        }
        self.picker.openai_fit = fit;
        for (_, _, said) in moved {
            self.info(said);
        }
        self.fit_openai();
    }

    /// Each member moved off the codex wrapper whose model the plan's
    /// list is yet to check: one the plan has no more goes on the plan's
    /// default. Once each, when a list comes: at
    /// the start, a sign-in here or outside, an OpenAI member's start. With
    /// no list, or one with no order, none changes and they wait on.
    pub(super) fn fit_openai(&mut self) {
        let provider = Provider::group_account();
        if self.picker.openai_fit.is_empty() || provider.api_catalog().is_some() {
            return;
        }
        let list = provider.models();
        let Some(default) = provider.default_of(&list) else { return };
        let to = provider.member_model(&default.slug);
        // checked: off the list once their models are kept
        let mut fit = Vec::new();
        for name in std::mem::take(&mut self.picker.openai_fit) {
            let Some(i) = agents::find(&self.agents, &name).filter(|&i| !self.agents[i].removed) else { continue };
            let Some(m) = self.agents[i].model.clone().or(self.opts.model.clone()).filter(|m| Provider::for_kind(harness::Kind::of(Some(m))) == Some(provider))
            else {
                continue;
            };
            let slug = provider.model_slug(&m).unwrap_or(&m);
            if list.iter().any(|x| x.slug == slug) {
                fit.push(name);
                continue;
            }
            let default = self.opts.model.clone();
            match self.agents[i].set_model(Some(to.clone()), default.as_deref()) {
                Ok(()) => {
                    let off = self.unfit_speed(i, true).map_or(String::new(), |off| format!(" {off}"));
                    self.info(format!("@{name} was on {m}. The plan has no {slug}. It now runs on {to}.{off}"));
                    fit.push(name);
                }
                // at work: the next list looks again
                Err(e) => {
                    self.error(format!("could not move @{name} off {m}: {e}"));
                    self.picker.openai_fit.push(name);
                }
            }
        }
        // not kept: a restart reads the old model, and checks it again
        if !fit.is_empty()
            && let Err(e) = self.kept_picks()
        {
            self.error(format!("could not keep the models of @{}: {e}. The next list or start checks them again.", fit.join(", @")));
            self.picker.openai_fit.extend(fit);
        }
        if let Err(e) = self.paths.keep_openai_fit(&self.picker.openai_fit) {
            crate::log!("collab: keeping the members the plan's list is yet to check: {e}");
        }
    }

    /// Keeps the members' models and efforts for collab's next start.
    pub(super) fn keep_picks(&self) {
        if let Err(e) = self.kept_picks() {
            crate::log!("collab: keeping the members' models and efforts: {e}");
        }
    }

    /// `keep_picks`, whether they were kept.
    fn kept_picks(&self) -> io::Result<()> {
        self.tell_pays();
        self.paths.keep_picks(self.agents.iter().map(|a| a.pick(&a.name)))
    }

    /// /effort @name [LEVEL]: how hard a member thinks, switched at once
    /// and kept for its next process; none: tern's picker, or its level
    /// and the choices.
    pub(super) fn effort(&mut self, rest: &str) {
        let mut words = rest.split_whitespace();
        let name = words.next().unwrap_or_default().trim_start_matches('@');
        let Some(i) = agents::find(&self.agents, name).filter(|&i| !self.agents[i].removed) else {
            return self.command_reply(format!("/effort @name LEVEL: one of {}, auto", EFFORTS.join(", ")));
        };
        let efforts = self.efforts_of(i);
        match words.next() {
            Some("auto") => self.set_auto_effort(i),
            None => {
                let on = effort_on(&self.agents[i]);
                let at = if self.tern { 0 } else { efforts.iter().position(|e| *e == on).unwrap_or(0) };
                self.panel = Some((Panel::Effort(i), at as u16));
            }
            Some(e) if efforts.contains(&e) => self.set_effort(i, e),
            Some(e) => self.command_reply(format!("/effort @{name} {e}: not one of {}", efforts.join(", "))),
        }
    }

    /// Member `i` thinks at `e` from now (one of `EFFORTS`; "default" is
    /// Claude Code's own).
    pub(crate) fn set_effort(&mut self, i: usize, e: &str) {
        let own = (e != "default").then(|| e.to_owned());
        let a = &mut self.agents[i];
        let name = a.name.clone();
        match a.set_effort(own) {
            Ok(()) => {
                a.auto_effort = false;
                self.command_reply(format!("@{name} now thinks at {e}"));
            }
            Err(err) => self.error(format!("could not switch @{name}'s effort: {err}")),
        }
        self.sync_efforts();
        self.keep_picks();
    }

    /// /fast @name [on|off] and /ultrafast: a member's speed mode, kept as
    /// its effort is; alone, it turns `speed` on, or off when it is on.
    pub(super) fn speed(&mut self, speed: Speed, rest: &str) {
        let mode = speed.name();
        let mut words = rest.split_whitespace();
        let name = words.next().unwrap_or_default().trim_start_matches('@');
        let Some(i) = agents::find(&self.agents, name).filter(|&i| !self.agents[i].removed) else {
            return self.command_reply(format!("/{mode} @name [on|off]: turn {mode} mode on or off for one member"));
        };
        let is_on = self.agents[i].speed == Some(speed);
        let on = match words.next() {
            None => !is_on,
            Some("on") => true,
            Some("off") => false,
            Some(w) => return self.command_reply(format!("/{mode} @{name} {w}: not one of on, off")),
        };
        if on == is_on {
            return self.command_reply(format!("@{name}: {mode} mode is already {}", if on { "on" } else { "off" }));
        }
        let said = match on.then(|| self.speed_of(i, speed)) {
            None => format!("@{name}: {mode} mode is off. Its next turn runs at the standard speed."),
            Some(Ok(cost)) => format!("@{name}: {mode} mode is on from its next turn; {cost}."),
            Some(Err(NoSpeed::No(why) | NoSpeed::Unknown(why))) => {
                return self.command_reply(format!("@{name}: {mode} mode does not go on. {why}"));
            }
        };
        if self.put_speed(i, on.then_some(speed)) {
            self.command_reply(said);
        }
        self.keep_picks();
    }

    /// Tells member `i`'s program its speed mode; whether it could.
    fn put_speed(&mut self, i: usize, speed: Option<Speed>) -> bool {
        let told = self.agents[i].set_speed(speed);
        if let Err(e) = &told {
            let stays = if speed.is_none() { ". The mode is off from its next start" } else { "" };
            self.error(format!("could not switch @{}'s speed: {e}{stays}", self.agents[i].name));
        }
        told.is_ok()
    }

    /// What `speed` costs member `i` on the model it is to run on, or why
    /// it does not go on.
    fn speed_of(&self, i: usize, speed: Speed) -> Result<String, NoSpeed> {
        let a = &self.agents[i];
        let features = a.harness.features();
        let Some(takes) = features.speed else {
            return Err(NoSpeed::No(format!("{} has no {} mode in Collab. Switch to another model with /model first.", self.model_of(i), speed.name())));
        };
        let Some(model) = self.runs_on(a) else {
            return Err(NoSpeed::Unknown(MODEL_UNKNOWN.into()));
        };
        let api = self.uses_api(a) || a.harness == harness::Kind::Claude && spend::claude_paid(a) == crate::store::Paid::Api;
        takes(model, speed, api, a.context)
    }

    /// The model member `a` runs on, with its version and without its
    /// program's prefix: an alias, and no model at all, by what its own
    /// program says it runs, as another member's can run another version.
    /// Before it says one, an alias by the version this collab knows.
    pub(super) fn runs_on<'a>(&'a self, a: &'a Agent) -> Option<&'a str> {
        let features = a.harness.features();
        let picked = a.model.as_deref().or(self.opts.model.as_deref());
        let version = picked.and_then(|m| features.versions.iter().find(|(alias, _)| *alias == m));
        let said = a.init.as_ref().map(|x| x.model.as_str()).filter(|m| !m.is_empty() && (picked.is_none() || version.is_some()));
        let model = said.or(version.map(|&(_, known)| known)).or(picked)?;
        Some(model.strip_prefix(features.prefix).unwrap_or(model))
    }

    /// Turns member `i`'s speed mode off when what it runs on has none now,
    /// and says so; the caller keeps the picks. `moved`: to another model,
    /// which has to be known to take the mode. On the same one, a list that
    /// does not say for now keeps it.
    fn unfit_speed(&mut self, i: usize, moved: bool) -> Option<String> {
        let speed = self.agents[i].speed?;
        let why = match self.speed_of(i, speed) {
            Err(NoSpeed::No(why)) => why,
            Err(NoSpeed::Unknown(why)) if moved => why,
            _ => return None,
        };
        self.put_speed(i, None);
        Some(format!("Its {} mode is off: {why}", speed.name()))
    }

    /// `unfit_speed` for the OpenAI members, once the plan's list or the
    /// sign-in changed; the efforts of those on `auto` too.
    pub(super) fn unfit_speeds(&mut self) {
        self.sync_efforts();
        for i in 0..self.agents.len() {
            if self.agents[i].speed.is_some()
                && self.agents[i].harness == harness::Kind::OpenAi
                && let Some(off) = self.unfit_speed(i, false)
            {
                self.info(format!("@{}: {off}", self.agents[i].name));
                self.keep_picks();
            }
        }
    }

    /// Member `i`'s turn did not run in fast mode, as Claude Code said: the
    /// mode goes off, so the screen shows no speed it does not have.
    pub(super) fn not_fast(&mut self, i: usize, why: &str) {
        let a = &self.agents[i];
        if a.speed.is_none() || a.speed_due {
            return;
        }
        let name = a.name.clone();
        self.put_speed(i, None);
        let why = crate::text::plain(why, 80);
        self.info(format!("@{name}: fast mode is off. Claude Code ran its turn at the standard speed ({why}). /fast @{name} tries again."));
        self.keep_picks();
    }

    /// The provider whose sign-in member `i` runs on: an OpenAI member's.
    pub(super) fn provider_of(&self, i: usize) -> Option<Provider> {
        let a = &self.agents[i];
        a.model.as_deref().or(self.opts.model.as_deref()).and_then(Provider::for_model)
    }

    /// Reads the kept sign-in into `sign_stamp`: the file read again only
    /// when it changed.
    pub(super) fn sign_read(&mut self) {
        let p = Provider::group_account();
        let stamp = Some(p.changed_at());
        let api_stamp = p.key_changed_at();
        if stamp != self.sign_stamp.0 || self.picker.api_stamp != api_stamp {
            self.picker.api_stamp = api_stamp;
            self.picker.api_catalog = p.api_catalog();
            let api = self.picker.api_catalog.is_some();
            self.sign_stamp = (stamp, !api && p.signed_out(), api || matches!(p.ready(), Ok(true)));
            p.settle_route(&self.hub);
            // another account's sign-in, with no sign-out seen between:
            // the plan's usage was the one before's
            let who = p.account();
            if who != self.picker.sign_who {
                self.limits.retain(|l| !plan_limit(&l.name));
                self.picker.sign_who = who;
            }
            // the plan and the API take the speed modes of other models
            self.unfit_speeds();
        }
    }

    pub(super) fn knows_model(&self, model: &str) -> bool {
        let model = crate::model_names::openai_of(model);
        let kind = harness::Kind::of(Some(&model));
        let f = kind.features();
        if f.catalog_ids
            && let Some(id) = model.strip_prefix(f.prefix)
        {
            return !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b));
        }
        let id = Provider::for_kind(kind).and_then(|p| p.model_slug(&model));
        match (&self.picker.api_catalog, id) {
            (Some(_), Some(id)) => !id.is_empty() && id.bytes().all(|b| b.is_ascii_graphic()),
            _ => known_model(&model),
        }
    }

    pub(super) fn warn_api_window(&mut self, model: Option<&str>) {
        if self.picker.api_catalog.is_some()
            && let Some(model) = model.map(crate::model_names::openai_of)
            && Provider::for_model(&model).is_some_and(|p| p.api_window_unknown(&model))
        {
            self.info(format!("Collab does not know the context window for {model}."));
        }
    }

    /// The providers whose sign-in a picker and /spawn's usage offer: those
    /// with none that lets a member run, as last read.
    pub(super) fn sign_in_rows(&self) -> impl Iterator<Item = Provider> + use<> {
        let ready = self.sign_stamp.2;
        Provider::ALL.into_iter().filter(move |_| !ready)
    }

    /// The model pickers' rows: `model_rows`, those of a provider with no
    /// sign-in left out, then a sign-in that is needed.
    pub(crate) fn picker_models(&self) -> impl Iterator<Item = (String, String)> + use<'_> {
        let ready = self.sign_stamp.2;
        let api = self.picker.api_catalog.as_ref();
        let catalog: Vec<_> = api.into_iter().flatten().map(|m| (format!("openai/{m}"), String::new())).collect();
        let use_plan = ready && api.is_none();
        let external = self.picker.external_models.as_ref();
        let failed = self.picker.external_error;
        let external_status = if self.picker.external_job.is_some() {
            // a refresh of a list that was read well says nothing
            (external.is_none() || failed.is_some()).then_some("Antigravity: reading models…")
        } else {
            failed.and_then(ExternalError::row)
        };
        model_rows(false)
            .filter(move |(m, _)| use_plan || Provider::for_model(m).is_none())
            .chain(catalog)
            .chain(self.sign_in_rows().map(|p| (format!("login:{}", p.id()), p.button().to_owned())))
            .chain(external.into_iter().flatten().map(|m| (m.clone(), String::new())))
            .chain(external_status.map(|why| (EXTERNAL_STATUS.to_owned(), why.to_owned())))
            .chain(self.picker.others.iter().map(|(id, model)| {
                let tools = model.tools.map(|has_tools| if has_tools { "calls tools" } else { "no tool calls" });
                let name = (model.name != model.id).then_some(model.name.as_str());
                let detail = match (name, tools) {
                    (Some(name), Some(tools)) => format!("{name} · {tools}"),
                    (Some(text), None) | (None, Some(text)) => text.to_owned(),
                    _ => String::new(),
                };
                (id.clone(), detail)
            }))
    }

    /// Why the model pickers lack a provider's models: what happened, what to
    /// do, the technical line.
    pub(crate) fn models_notice(&self) -> Option<[&'static str; 3]> {
        // while the list is read again, its row says so in place of the old failure
        self.picker.external_error.filter(|_| self.picker.external_job.is_none())?.notice()
    }

    /// Where model `m` is in the pickers' rows.
    pub(super) fn picker_at(&self, m: &str) -> u16 {
        self.picker_models().position(|(x, _)| x == m).unwrap_or(0) as u16
    }

    /// Reads whether the person signed out of codex, here or outside, and
    /// moves the OpenAI members with it: signed out, none is picked to
    /// review or take a task, and their reviews go to others; signed in
    /// again, what waited goes to them, once each.
    pub(super) fn sign_state(&mut self) {
        self.sign_read();
        let out = self.picker.logging_out || self.sign_stamp.1;
        // a member moved to another model follows its new one
        let want = |i: usize| out && !self.agents[i].removed && self.provider_of(i).is_some();
        if out == self.signed_out && (0..self.agents.len()).all(|i| self.agents[i].signed_out == want(i)) {
            return;
        }
        let wants: Vec<bool> = (0..self.agents.len()).map(want).collect();
        // the plan's usage was the account's signed out of: the next one's
        // comes with its first answer or the next codex read
        if out && !self.signed_out {
            self.limits.retain(|l| !plan_limit(&l.name));
        }
        self.signed_out = out;
        let (mut names, mut newly, mut working, mut freed) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for (a, &w) in self.agents.iter_mut().zip(&wants) {
            if !w && a.signed_out {
                freed.push(a.name.clone());
            }
            if w && !a.signed_out {
                newly.push(a.name.clone());
                if matches!(a.status, Status::Working | Status::Asking) {
                    working.push(a.name.clone());
                }
            }
            a.signed_out = w;
            if w {
                names.push(a.name.clone());
            }
        }
        self.hub.set_signed_out(names);
        for name in newly {
            self.idle_advisor_ended(&name, true);
            if let Err(e) = server::hand_over_reviews(&self.hub, &name) {
                self.error(format!("could not give @{name}'s reviews to others: {e}"));
            }
        }
        // their turns stop, on a sign-out here or outside
        if !working.is_empty() {
            self.interrupt(&working);
        }
        // what waited goes to those who may work again, once each; the
        // rest waits on, and a person's message in it opens no window again
        if !freed.is_empty() && !self.waiting && !self.paused {
            let (go, wait) = std::mem::take(&mut self.held).into_iter().partition(|h| freed.contains(&h.0));
            self.held = wait;
            for (name, about, text) in go {
                if let Some(i) = agents::find(&self.agents, &name) {
                    self.tell(i, about, text);
                }
            }
        }
    }

    /// /logout `rest`: the first asks, a second within LOGOUT_ASK signs
    /// out. No member is removed: the OpenAI ones stop until the person
    /// signs in again, or go on with an API key, as the ask says.
    pub(super) fn logout(&mut self, rest: &str) {
        match rest {
            "openai --api-key" => {
                self.picker.logout_ask = None;
                return match Provider::group_account().remove_key() {
                    Ok(note) => {
                        self.sign_state();
                        self.command_reply(note);
                    }
                    Err(error) => self.error(error),
                };
            }
            "openai" => {
                self.picker.logout_ask = None;
                return self
                    .command_reply("Use /logout openai --chatgpt to sign out of ChatGPT. Use /logout openai --api-key to remove the saved API key.".into());
            }
            _ => {}
        }
        let Some(provider) = Provider::typed(if rest == "openai --chatgpt" { "openai" } else { rest }) else {
            return self.command_reply("Use /logout openai to choose which credential to remove.".into());
        };
        // one at a time: a second would take the stop /stop @all gives the
        // first
        if self.picker.logging_out {
            self.picker.logout_ask = None;
            return self.command_reply(format!("{}: the sign-out is under way; /stop @all ends it.", provider.command()));
        }
        // A tokenless sign-in that ended can still be signed out explicitly.
        match provider.can_sign_out() {
            Ok(true) => {}
            Ok(false) => {
                self.picker.logout_ask = None;
                return self.command_reply(format!("{}: not signed in.", provider.command()));
            }
            Err(e) => {
                self.picker.logout_ask = None;
                return self.error(format!("/logout {}: {e}", provider.command()));
            }
        }
        let members: Vec<usize> = (0..self.agents.len()).filter(|&i| !self.agents[i].removed && self.provider_of(i) == Some(provider)).collect();
        if !self.picker.logout_ask.is_some_and(|(p, until)| p == provider && Instant::now() < until) {
            self.picker.logout_ask = Some((provider, Instant::now() + LOGOUT_ASK));
            let working = members.iter().filter(|&&i| matches!(self.agents[i].status, Status::Working | Status::Asking)).count();
            let n = members.len();
            // with an API key the members go on with it: the person is told
            // it is billed, not that they stop
            let mut said = match provider.key_after_sign_out() {
                Some(source) => format!(
                    "{n} OpenAI {} may go on with {source} after the sign-out. OpenAI charges for API requests. Nothing is removed.",
                    if n == 1 { "member" } else { "members" }
                ),
                None => format!("{n} OpenAI {} until you sign in again. Nothing is removed.", if n == 1 { "member stops" } else { "members stop" }),
            };
            match working {
                0 => {}
                1 => said.push_str(" 1 of them works now: its turn stops."),
                w => said.push_str(&format!(" {w} of them work now: their turns stop.")),
            }
            return self.command_reply(format!("{said} Type /logout {rest} again in {} s to confirm.", LOGOUT_ASK.as_secs()));
        }
        self.picker.logout_ask = None;
        let Some(tx) = self.tx.clone() else { return };
        self.picker.logging_out = true;
        self.sign_state();
        // each sign-out its own stop: /stop @all and /quit end this one
        self.logout_stop = Arc::new(AtomicBool::new(false));
        let stop = self.logout_stop.clone();
        let spawned = self.event_workers.spawn("logout", move |_| {
            let _ = tx.send(Ev::SignedOut(provider, provider.sign_out(&stop)));
        });
        if let Err(e) = spawned {
            self.signed_out_ended(provider, Err(e.to_string()));
        }
    }

    /// /logout's sign-out ended: said, and the members move with what
    /// the sign-in is now (a failed one leaves it as it was).
    pub(super) fn signed_out_ended(&mut self, provider: Provider, got: Result<String, String>) {
        self.picker.logging_out = false;
        match got {
            Ok(said) => self.command_reply(format!("{}: {said}", provider.command())),
            Err(e) => self.error(format!("/logout {}: {e}", provider.command())),
        }
        self.sign_state();
    }
}
impl App {
    /// Where the terminal's Members window opens: on the model the member
    /// picked in it runs on; tern's keeps 0. Each opening reads the kept
    /// sign-in once, for its rows; a frame reads none.
    pub(super) fn members_at(&mut self) -> u16 {
        self.sign_read();
        if self.tern {
            return 0;
        }
        let a = self.agents.iter().filter(|a| !a.removed).find(|a| Some(&a.name) == self.crew.as_ref()).or(self.agents.iter().find(|a| !a.removed));
        let on = a.and_then(|a| a.model.as_deref()).unwrap_or("default");
        self.picker_at(on)
    }
}
