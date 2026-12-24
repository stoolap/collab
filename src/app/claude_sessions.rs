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

//! `/spawn NAME [MODEL] --resume [SESSION]`: a member that goes on with a
//! copy of a Claude Code session of the project's folder, as
//! `collab --resume NAME=SESSION` starts one. A session's title goes to the
//! person's screen only: no reply, message or log has it.

use super::*;
use crate::harness::claude::session_env::member_config;
use crate::harness::claude::sessions::{self, Saved};

const USAGE: &str = "/spawn name [MODEL] --resume [SESSION]: a name of 1 to 32 of a-z 0-9 _ -, not yours; \
                     a Claude Code model; a session's id. With no SESSION it lists the sessions of this folder.";

/// The sessions the picker shows, and the member the picked one becomes.
/// With a session typed no picker opens: this waits for its id.
pub(crate) struct Pick {
    pub(crate) name: String,
    model: Option<String>,
    typed: Option<String>,
    /// None while they are read.
    pub(crate) rows: Option<Vec<Saved>>,
    /// Stops the read; it also tells this one's answer from an older one's.
    stop: Arc<AtomicBool>,
}

/// What a read of the sessions gives.
pub(crate) enum Read {
    Rows(Vec<Saved>),
    /// The id of the session that was typed.
    Found(Option<String>),
}

impl Drop for Pick {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The start of a session's id, as the picker and the replies show it.
pub(crate) fn short(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

impl Pick {
    pub(crate) fn title(&self) -> String {
        format!("Resume as @{}", self.name)
    }

    pub(crate) fn subtitle(&self) -> &'static str {
        if self.rows.is_none() { "Reading this folder's Claude Code sessions…" } else { "Goes on with a copy of the session" }
    }
}

/// How long ago a session changed, as its row shows it.
pub(crate) fn changed(s: &Saved) -> String {
    match refs::ago(s.changed, chrono::Utc::now().timestamp()) {
        now if now == "now" => now,
        ago => format!("{ago} ago"),
    }
}

impl App {
    /// `/spawn`'s words with `--resume` at `at`.
    pub(super) fn spawn_resume(&mut self, words: &[&str], at: usize) {
        let (before, after) = (&words[..at], &words[at + 1..]);
        let (&[name, ref model @ ..], [] | [_]) = (before, after) else { return self.command_reply(USAGE.into()) };
        let name = name.trim_start_matches('@');
        if !valid_name(name) || name == self.opts.human || model.len() > 1 {
            return self.command_reply(USAGE.into());
        }
        let model = model.first().copied();
        if let Err(why) = self.may_resume(name, model) {
            return self.command_reply(why);
        }
        if let Some(first) = self.session_pick.as_ref().filter(|p| p.typed.is_some()) {
            let text = format!("Still looking for @{}'s session: type this again when it has joined. Esc or /stop @all ends the search.", first.name);
            return self.command_reply(text);
        }
        self.read_sessions(name, model, after.first().copied());
    }

    /// Why no member `name` can go on with a session on `model`, if so.
    fn may_resume(&self, name: &str, model: Option<&str>) -> Result<(), String> {
        if let Some(i) = agents::find(&self.agents, name) {
            return Err(if self.agents[i].removed {
                format!("@{name} was a member here and has its own conversation: choose another name")
            } else {
                format!("@{name} is already a member: choose another name")
            });
        }
        match self.hub.read(|s| s.saved_session(name)) {
            Ok(None) => {}
            Ok(Some(_)) => return Err(format!("@{name} was a member here and has its own conversation: choose another name")),
            Err(e) => return Err(format!("could not read @{name}'s session: {e}")),
        }
        let on = model.or(self.opts.model.as_deref());
        let known = model.is_none_or(|m| m != "default" && sign_in_choice(m).is_none() && self.knows_model(m));
        if !known || harness::Kind::of(on) != harness::Kind::Claude {
            let on = on.unwrap_or_default();
            return Err(format!("A Claude Code session needs a Claude Code model, and {on} is not one. Type /spawn {name} opus --resume, for example."));
        }
        Ok(())
    }

    /// Where member `name`'s Claude Code finds the sessions of this folder.
    fn sessions_of(&self, name: &str) -> io::Result<std::path::PathBuf> {
        let config = member_config(&self.paths, name, &self.paths.root).ok_or_else(|| io::Error::other("the home folder is not known"))?;
        Ok(sessions::folder(&config, &self.paths.root))
    }

    /// The member that runs on session `id`, if one does.
    fn session_member(&self, id: &str) -> Option<&str> {
        self.agents.iter().find(|a| a.session.as_deref() == Some(id)).map(|a| a.name.as_str())
    }

    /// Looks for the session `typed`, or opens the picker with none. A thread
    /// reads the folder.
    fn read_sessions(&mut self, name: &str, model: Option<&str>, typed: Option<&str>) {
        let folder = match self.sessions_of(name) {
            Ok(folder) => folder,
            Err(e) => return self.error(format!("could not read the Claude Code sessions: {e}")),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let typed = typed.map(str::to_owned);
        self.session_pick = Some(Pick { name: name.to_owned(), model: model.map(str::to_owned), typed: typed.clone(), rows: None, stop: stop.clone() });
        if typed.is_none() {
            self.panel = Some((Panel::Sessions, 0));
        }
        let root = self.paths.root.clone();
        let taken: Vec<String> = self.agents.iter().filter_map(|a| a.session.clone()).collect();
        // `ends` is set when collab ends, `stop` when this read is not wanted
        let read = move |ends: &AtomicBool| {
            let stopped = || stop.load(Ordering::Relaxed) || ends.load(Ordering::Relaxed);
            let read = match &typed {
                None => sessions::list(&folder, &root, &taken, &stopped).map(Read::Rows),
                Some(typed) => sessions::find(&folder, &root, typed, &stopped).map(Read::Found),
            };
            (stop, read)
        };
        let Some(tx) = self.tx.clone() else {
            // a test has no thread to wait for
            let (stop, read) = read(&AtomicBool::new(false));
            return self.sessions_read(&stop, read);
        };
        let started = self.event_workers.spawn("sessions", move |ends| {
            let (stop, read) = read(&ends);
            let _ = tx.send(Ev::Sessions(stop, read));
        });
        if let Err(e) = started {
            self.close_sessions();
            self.error(format!("could not read the Claude Code sessions: {e}"));
        }
    }

    /// The sessions are read. A picker closed or a search ended since then
    /// takes nothing.
    pub(super) fn sessions_read(&mut self, stop: &Arc<AtomicBool>, read: io::Result<Read>) {
        let Some(pick) = self.session_pick.as_mut().filter(|p| Arc::ptr_eq(&p.stop, stop)) else { return };
        if pick.typed.is_none() && !matches!(self.panel, Some((Panel::Sessions, _))) {
            self.session_pick = None;
            return;
        }
        match read {
            Ok(Read::Found(id)) => self.session_found(id),
            Ok(Read::Rows(rows)) if !rows.is_empty() => pick.rows = Some(rows),
            Ok(Read::Rows(_)) => {
                self.close_sessions();
                let root = self.paths.root.display();
                self.command_reply(format!(
                    "{root} has no Claude Code session to go on with. Only a session you began in this folder is listed: run claude there first, or /spawn a new member."
                ));
            }
            Err(e) => {
                self.close_sessions();
                self.error(format!("could not read the Claude Code sessions: {e}"));
            }
        }
    }

    /// The search for a typed session ended with `id`.
    fn session_found(&mut self, id: Option<String>) {
        let Some(mut pick) = self.session_pick.take() else { return };
        if let Some(id) = id {
            return self.join_session(&pick, &id);
        }
        let (root, typed) = (self.paths.root.display(), pick.typed.take().unwrap_or_default());
        let model = pick.model.as_ref().map(|m| format!(" {m}")).unwrap_or_default();
        self.command_reply(format!("{root} has no Claude Code session {typed}. /spawn {}{model} --resume lists its sessions.", pick.name));
    }

    pub(super) fn close_sessions(&mut self) {
        self.session_pick = None;
        if matches!(self.panel, Some((Panel::Sessions, _))) {
            self.panel = None;
        }
    }

    /// Whether a typed session is looked for, with no picker on the screen.
    pub(super) fn finds_session(&self) -> bool {
        self.session_pick.as_ref().is_some_and(|p| p.typed.is_some())
    }

    /// Ends a read that still runs. A picker that has its rows stays.
    pub(super) fn stop_session_read(&mut self) {
        if self.session_pick.as_ref().is_some_and(|p| p.rows.is_none()) {
            self.close_sessions();
        }
    }

    /// The picker's row `id` is the one its keys act on.
    pub(super) fn select_session(&mut self, id: &str) {
        let rows = self.session_pick.as_ref().and_then(|p| p.rows.as_ref());
        if let Some(at) = rows.and_then(|rows| rows.iter().position(|s| s.id == id)) {
            self.panel = Some((Panel::Sessions, at as u16));
        }
    }

    /// The picker's row `id` was taken: its member joins.
    pub(super) fn take_session(&mut self, id: &str) {
        let listed = self.session_pick.as_ref().and_then(|p| p.rows.as_ref()).is_some_and(|rows| rows.iter().any(|s| s.id == id));
        if !listed {
            return;
        }
        let Some(pick) = self.session_pick.take() else { return };
        self.close_sessions();
        self.join_session(&pick, id);
    }

    /// `pick`'s member joins on session `id`, if the group still allows it:
    /// it may have changed since the read began.
    fn join_session(&mut self, pick: &Pick, id: &str) {
        match self.may_resume(&pick.name, pick.model.as_deref()) {
            Ok(()) => self.resume_session(&pick.name, pick.model.as_deref(), id),
            Err(why) => self.command_reply(why),
        }
    }

    fn resume_session(&mut self, name: &str, model: Option<&str>, id: &str) {
        if let Some(on) = self.session_member(id) {
            let text = format!("@{on} runs on session {}. /spawn {name} --resume lists the others.", short(id));
            return self.command_reply(text);
        }
        // kept before it joins: a restart before its first message keeps it
        if let Err(e) = self.hub.write(|s| s.save_origin(name, id)) {
            return self.error(format!("could not keep @{name}'s session: {e}"));
        }
        self.add_member(name, model, Some(id));
        self.sync_roster();
        self.command_reply(format!("@{name} is a member; it goes on with a copy of session {} on its first message", short(id)));
    }

    /// The picker's keys, on every screen: Tern and the page send them here
    /// and draw the row that is picked.
    pub(super) fn sessions_key(&mut self, k: KeyEvent) -> bool {
        let Some((Panel::Sessions, at)) = self.panel else { return false };
        let rows = self.session_pick.as_ref().and_then(|p| p.rows.as_deref()).unwrap_or_default();
        let last = rows.len().saturating_sub(1) as u16;
        match k.code {
            KeyCode::Up => self.panel = Some((Panel::Sessions, at.saturating_sub(1))),
            KeyCode::Down => self.panel = Some((Panel::Sessions, (at + 1).min(last))),
            KeyCode::PageUp => self.panel = Some((Panel::Sessions, at.saturating_sub(10))),
            KeyCode::PageDown => self.panel = Some((Panel::Sessions, at.saturating_add(10).min(last))),
            KeyCode::Enter if !k.repeat => {
                if let Some(id) = rows.get(usize::from(at)).map(|s| s.id.clone()) {
                    self.take_session(&id);
                }
            }
            KeyCode::Esc | KeyCode::Char('q') => self.close_sessions(),
            _ => {}
        }
        true
    }
}

#[cfg(test)]
#[path = "claude_sessions/tests.rs"]
pub(crate) mod tests;
