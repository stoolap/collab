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

//! Who is in the group: members that join, leave or get a new name, their
//! roles, what each is doing and how it is paid, and the person.

use super::*;

/// How a member's turns are paid, for who goes first among the as free.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pays {
    /// A subscription plan.
    Plan,
    /// The API, or a route not known yet (a Claude member before its init,
    /// a wrapper member).
    Other,
    /// An OpenAI member: the plan or the API, as the group's OpenAI login
    /// is now.
    OpenAi,
}

impl Hub {
    /// Marks `name` online and returns its slot, or None if it already is.
    pub fn join(&self, name: &str) -> Option<usize> {
        let mut st = self.lock();
        // the members a poll counts may change
        st.board_ok = false;
        if let Some(i) = st.agents.iter().position(|s| s.name == name) {
            let slot = &mut st.agents[i];
            if slot.online {
                return None;
            }
            slot.online = true;
            slot.cancelled = 0;
            // a new connection may be a new conversation: the board whole
            slot.board.clear();
            return Some(i);
        }
        st.agents.push(Slot::new(name, true));
        Some(st.agents.len() - 1)
    }

    pub fn leave(&self, slot: usize) {
        let mut st = self.lock();
        st.agents[slot].online = false;
        st.agents[slot].cancelled = u64::MAX;
        self.held_calls.clear(&st.agents[slot].name);
        st.board_ok = false;
        let counted = st.roster.is_none();
        drop(st);
        self.wake.notify_all();
        if counted && let Some(_work) = self.admit() {
            let _ = self.settle_polls();
        }
    }

    /// Why member `name` cannot be renamed now, if it cannot: what waits
    /// under its name and would go to it, not to the new one.
    pub fn rename_held(&self, name: &str) -> stoolap::Result<Option<String>> {
        // a change waiting for its review goes with it (rename_member)
        let st = self.lock();
        let checking: Vec<i64> = st.checking.iter().map(|c| c.id).collect();
        st.session.rename_held(name, &checking)
    }

    /// Member `old` is `new` from now on: its rows in the database and
    /// what collab keeps of it here (/rename @old new).
    pub fn rename_member(&self, old: &str, new: &str) -> stoolap::Result<()> {
        self.move_member_name(old, new, false)
    }

    /// Undo a rename that could not save the member files.
    pub(crate) fn undo_rename_member(&self, old: &str, new: &str) -> stoolap::Result<()> {
        self.move_member_name(new, old, true)
    }

    fn move_member_name(&self, old: &str, new: &str, undo: bool) -> stoolap::Result<()> {
        let mut st = self.lock();
        if st.agents.iter().any(|s| s.name == new) {
            return Err(stoolap::Error::internal(format!("@{new} is a member here")));
        }
        let checking: Vec<i64> = st.checking.iter().map(|c| c.id).collect();
        if let Some(why) = st.session.rename_held(old, &checking)? {
            return Err(stoolap::Error::internal(why));
        }
        st.session.rename_member(old, new, undo)?;
        self.open_questions_version.fetch_add(1, Ordering::Release);
        st.session.rename_folded(old, new);
        self.api_spend.rename_member(old, new);
        // its MCP servers' processes are kept by its name
        crate::runtime::forward::end_member(&self.personal_mcp, old);
        self.moves.revoke(old);
        st.board_ok = false;
        let to = |n: &mut String| {
            if n == old {
                new.clone_into(n);
            }
        };
        for poll in &mut st.open_polls {
            to(&mut poll.author);
            poll.voters.iter_mut().for_each(to);
        }
        st.ready.iter_mut().for_each(|(n, _)| to(n));
        st.approved.iter_mut().for_each(|(n, _)| to(n));
        st.changes.iter_mut().for_each(|c| to(&mut c.1));
        st.agents.iter_mut().for_each(|s| to(&mut s.name));
        st.roles.iter_mut().for_each(|(n, _)| to(n));
        Ok(())
    }

    /// The slot of member `name` while it is connected.
    pub fn online_slot(&self, name: &str) -> Option<usize> {
        self.lock().agents.iter().position(|s| s.name == name && s.online)
    }

    /// Records what member `name` is doing, for `online`: `since` is when
    /// its turn began, if it is working.
    pub fn set_doing(&self, name: &str, doing: &str, since: Option<Instant>) {
        let mut st = self.lock();
        if let Some(s) = st.agents.iter_mut().find(|s| s.name == name) {
            doing.clone_into(&mut s.doing);
            s.since = since;
        }
    }

    /// Marks that collab fills member `name`'s build target, until
    /// `end_fill`. The flag tells it to stop; None when one runs already.
    pub(crate) fn start_fill(&self, name: &str) -> Option<Arc<AtomicBool>> {
        let filling = &mut self.lock().filling;
        if filling.iter().any(|(who, _)| who == name) {
            return None;
        }
        let stop = Arc::new(AtomicBool::new(false));
        filling.push((name.to_owned(), stop.clone()));
        Some(stop)
    }

    pub(crate) fn end_fill(&self, name: &str) {
        self.lock().filling.retain(|(who, _)| who != name);
    }

    /// /stop: the fills of `names`' build targets end and leave no part.
    pub(crate) fn stop_fills(&self, names: &[String]) {
        let all = names.iter().any(|n| n == "all");
        for (_, stop) in self.lock().filling.iter().filter(|(who, _)| all || names.contains(who)) {
            stop.store(true, Ordering::Release);
        }
    }

    /// Whether member `name`'s turn runs, as the screen saw it last.
    pub fn working(&self, name: &str) -> bool {
        self.lock().agents.iter().any(|s| s.name == name && s.since.is_some())
    }

    /// Records until when member `name`'s prompt cache stays warm: a
    /// review goes to a warm member rather than an as free cold one.
    pub fn set_warm(&self, name: &str, until: Option<Instant>) {
        if let Some(s) = self.lock().agents.iter_mut().find(|s| s.name == name) {
            s.warm = until;
        }
    }

    /// Sets how the members' turns are paid: a review goes to a member on a
    /// plan before an as free other. The TUI sets it when a
    /// member's model, init or login changes, not each frame.
    pub fn set_pays(&self, pays: Vec<(String, Pays)>) {
        self.lock().pays = pays;
    }

    /// The members a subscription plan pays now: the OpenAI ones only while
    /// no API key is selected, read here, when a member is picked, not each
    /// frame.
    pub fn on_plan(&self) -> Vec<String> {
        let openai = !self.api_spend.is_api();
        let plan = |p: Pays| p == Pays::Plan || p == Pays::OpenAi && openai;
        self.lock().pays.iter().filter(|(_, p)| plan(*p)).map(|(n, _)| n.clone()).collect()
    }

    /// The members whose prompt cache is warm now.
    pub fn warm(&self) -> Vec<String> {
        self.warm_at(Instant::now())
    }

    pub(crate) fn warm_at(&self, now: Instant) -> Vec<String> {
        self.lock().agents.iter().filter(|s| s.warm.is_some_and(|w| w > now)).map(|s| s.name.clone()).collect()
    }

    /// Sets the members collab runs: a member that has not started yet
    /// can still be asked to review, and starts when it is woken.
    pub fn set_roster(&self, names: Vec<String>) {
        let mut st = self.lock();
        st.roster = Some(names);
        st.board_ok = false;
        drop(st);
        let _ = self.settle_polls();
    }

    /// Sets the person collab runs the members for: polls wait on their
    /// vote too.
    pub fn set_person(&self, name: &str) {
        let mut st = self.lock();
        st.person = Some(name.to_owned());
        st.board_ok = false;
    }

    /// The person collab runs the members for, if it runs them.
    pub fn person(&self) -> Option<String> {
        self.lock().person.clone()
    }

    /// Sets the messages for the person the screen shows unread.
    pub fn set_unread(&self, ids: &[i64]) {
        ids.clone_into(&mut self.lock().unread);
    }

    /// The messages for the person not read yet on the screen.
    pub fn unread(&self) -> Vec<i64> {
        self.lock().unread.clone()
    }

    /// Whether `name` may join: one of the members collab runs, or anyone
    /// under `collab serve`, where members join on their own.
    pub fn may_join(&self, name: &str) -> bool {
        self.lock().roster.as_ref().is_none_or(|r| r.iter().any(|n| n == name))
    }

    /// The members that can review: the roster, else those online.
    pub fn members(&self) -> Vec<String> {
        voters(&self.lock())
    }

    /// Sets the members' roles, as kept in the data directory.
    pub fn set_roles(&self, roles: Vec<(String, Role)>) {
        self.lock().roles = roles;
    }

    /// Sets member `name`'s role; none takes it away.
    pub fn set_role(&self, name: &str, role: Option<Role>) {
        let mut st = self.lock();
        st.roles.retain(|(n, _)| n != name);
        st.roles.extend(role.map(|r| (name.to_owned(), r)));
    }

    /// The members' roles.
    pub fn roles(&self) -> Vec<(String, Role)> {
        self.lock().roles.clone()
    }

    /// Sets the members that cannot work until the person signs in again.
    pub fn set_signed_out(&self, names: Vec<String>) {
        self.lock().signed_out = names;
    }

    /// The members that cannot work until the person signs in again.
    pub fn signed_out(&self) -> Vec<String> {
        self.lock().signed_out.clone()
    }

    /// Member `name`'s role, if it has one.
    pub fn role(&self, name: &str) -> Option<Role> {
        role_of(&self.lock().roles, name)
    }

    /// Writes the online agents, comma separated, to `out`, each with its
    /// role and what it is doing if collab runs it: "bob (writer · Bash
    /// cargo test · 2m)". What it does is cut to 40 characters: every
    /// member reads this line in every read.
    pub fn online(&self, out: &mut String) {
        let st = self.lock();
        for (i, s) in st.agents.iter().filter(|s| s.online).enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&s.name);
            // written straight to `out`, with no part made on its own
            let mut sep = " (";
            if let Some(role) = role_of(&st.roles, &s.name) {
                out.push_str(sep);
                out.push_str(role.name());
                sep = " · ";
            }
            if !s.doing.is_empty() {
                out.push_str(sep);
                match s.doing.char_indices().nth(40) {
                    Some((i, _)) => {
                        out.push_str(&s.doing[..i]);
                        out.push('…');
                    }
                    None => out.push_str(&s.doing),
                }
                sep = " · ";
                if let Some(t) = s.since {
                    out.push_str(sep);
                    write_elapsed(out, t.elapsed());
                }
            }
            if sep != " (" {
                out.push(')');
            }
        }
    }
}

/// A member's role, which the person sets: it changes what collab asks of
/// it. A member with none writes code and reviews it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Woken first for an open task; reviews code only when no one else can.
    Writer,
    /// Reviews code first.
    Reviewer,
    /// Reviews plans first; reviews code and takes open tasks only when no
    /// one else can.
    Advisor,
}

impl Role {
    pub const ALL: [Role; 3] = [Role::Writer, Role::Reviewer, Role::Advisor];

    pub fn name(self) -> &'static str {
        match self {
            Role::Writer => "writer",
            Role::Reviewer => "reviewer",
            Role::Advisor => "advisor",
        }
    }

    pub fn parse(s: &str) -> Option<Role> {
        Role::ALL.into_iter().find(|r| r.name() == s)
    }
}

/// `name`'s role in `roles`.
pub fn role_of(roles: &[(String, Role)], name: &str) -> Option<Role> {
    roles.iter().find(|(n, _)| n == name).map(|&(_, r)| r)
}

/// The members: the roster, else those online.
pub(super) fn voters(st: &State) -> Vec<String> {
    match &st.roster {
        Some(r) => r.clone(),
        None => st.agents.iter().filter(|s| s.online).map(|s| s.name.clone()).collect(),
    }
}
