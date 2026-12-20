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

use super::*;

pub(in crate::tui) mod search;

/// An optional header in the kept stream. It stores no message bodies.
#[derive(Default, serde::Deserialize, serde::Serialize)]
pub(in crate::tui) struct InboxHistory {
    pub(in crate::tui) after: i64,
    pub(in crate::tui) unread: HashSet<i64>,
    #[serde(skip)]
    pub(super) restored: usize,
    #[serde(skip)]
    questions_version: u64,
    #[serde(skip)]
    questions: HashMap<i64, store::open_questions::OpenQuestion>,
}

struct Link {
    root: i64,
    mine: bool,
    to_me: bool,
}

impl Link {
    fn post(links: &HashMap<i64, Self>, id: i64, author: &str, body: &str, human: &str) -> Self {
        let up = tsp::answers(body).and_then(|id| links.get(&id));
        let root = up.map_or(id, |link| link.root);
        let mine = author == human;
        let mut to_me = !mine && up.is_some_and(|link| link.mine);
        if !mine && !to_me {
            hub::for_each_addressed(body, |name| to_me |= name == human || name == "all");
        }
        Self { root, mine, to_me }
    }
}

impl App {
    pub(in crate::tui) fn refresh_open_questions(&mut self) -> bool {
        let version = self.hub.open_questions_version();
        if version == self.inbox_history.questions_version {
            return false;
        }
        match self.hub.read(|s| s.person_open_questions(&self.opts.human)) {
            Ok(questions) => {
                self.inbox_history.questions = questions;
                self.inbox_history.questions_version = version;
                true
            }
            Err(e) => {
                crate::log!("collab: could not read open questions: {e}");
                false
            }
        }
    }

    pub(in crate::tui) fn open_question(&self, id: i64) -> Option<&store::open_questions::OpenQuestion> {
        self.inbox_history.questions.get(&id).filter(|q| self.question_asker_is_present(&q.asker))
    }

    pub(in crate::tui) fn open_question_from_departed_member(&self, id: i64) -> bool {
        self.inbox_history.questions.get(&id).is_some_and(|q| !self.question_asker_is_present(&q.asker))
    }

    fn question_asker_is_present(&self, asker: &str) -> bool {
        self.agents.iter().any(|a| !a.removed && a.name == asker)
    }

    pub(super) fn open_question_ids(&self) -> impl Iterator<Item = i64> + '_ {
        self.inbox_history.questions.keys().copied().filter(|&id| self.open_question(id).is_some())
    }

    pub(in crate::tui) fn restore_open_questions(&mut self) {
        if self.inbox_history.questions.is_empty() {
            return;
        }
        let present: HashSet<_> = self.entries.iter().map(|entry| entry.post).collect();
        let mut missing: Vec<_> = self.open_question_ids().filter(|id| !present.contains(id)).collect();
        missing.sort_unstable();
        if missing.is_empty() {
            return;
        }
        let mut posts = Vec::with_capacity(missing.len());
        if let Err(e) = self.hub.read(|s| {
            s.inbox_posts(&missing, |post| {
                posts.push(post);
                true
            })
        }) {
            crate::log!("collab: could not restore open questions: {e}");
            return;
        }
        for post in posts {
            self.restore_post(post, Some(true));
        }
    }

    /// Load only the conversations in My messages. Store bodies stay borrowed
    /// until the link pass has found the conversations to retain.
    pub(super) fn restore_inbox(&mut self, waiting: &[i64]) {
        let human = &self.opts.human;
        let hub = &self.hub;
        let stop = || hub.is_stopping();
        let Some(result) = hub.read_until(stop, |s| {
            let mut links = HashMap::<i64, Link>::new();
            let mut addressed = Vec::new();
            s.inbox_links(self.inbox_history.after, |id, author, kind, body| {
                if stop() {
                    return false;
                }
                if author == SYSTEM {
                    return true;
                }
                let link = Link::post(&links, id, author, body, human);
                if link.to_me {
                    addressed.push((id, link.root, kind == "plan"));
                }
                links.insert(id, link);
                true
            })?;
            if stop() || (addressed.is_empty() && waiting.is_empty()) {
                return Ok::<_, stoolap::Error>(Vec::new());
            }
            let mut roots: HashSet<i64> = waiting.iter().filter_map(|id| links.get(id).map(|link| link.root)).collect();
            // A system review notice is its own row. Two waiting posts in
            // one conversation, however, only take one row between them.
            let separate = waiting.iter().filter(|id| !links.contains_key(*id)).count();
            let limit = tsp::MEMBER_SHOWN.saturating_sub(separate);
            for (id, root, plan) in addressed.into_iter().rev() {
                if stop() || roots.len() >= limit {
                    break;
                }
                if roots.contains(&root) {
                    continue;
                }
                if plan && matches!(s.plan_step(id)?, Some(store::PlanStep::Replaced(_) | store::PlanStep::Cancelled)) {
                    continue;
                }
                roots.insert(root);
            }
            let exists: HashSet<_> = self.entries.iter().filter(|e| e.post > 0).map(|e| e.post).collect();
            let mut missing: Vec<_> = links.iter().filter(|(id, link)| roots.contains(&link.root) && !exists.contains(*id)).map(|(&id, _)| id).collect();
            missing.sort_unstable();
            let mut posts = Vec::with_capacity(missing.len());
            if stop() {
                return Ok(Vec::new());
            }
            s.inbox_posts(&missing, |post| {
                let to_me = links.get(&post.id).is_some_and(|link| link.to_me);
                posts.push((post, to_me));
                !stop()
            })?;
            Ok(posts)
        }) else {
            return;
        };
        let posts = match result {
            Ok(posts) if !stop() => posts,
            Ok(_) => return,
            Err(e) => return crate::log!("collab: could not restore My messages: {e}"),
        };
        for (post, to_me) in posts {
            self.restore_post(post, Some(to_me));
        }
    }

    pub(super) fn prune_inbox_unread(&mut self) {
        if !self.inbox_history.unread.is_empty() {
            let listed = self.inbox_post_ids();
            let live: HashSet<_> = self.unread.iter().map(|&i| self.entries[i].post).collect();
            self.inbox_history.unread.retain(|post| listed.contains(post) && !live.contains(post));
        }
    }

    pub(super) fn kept_inbox(&self, from: usize) -> InboxHistory {
        let mut unread = self.inbox_history.unread.clone();
        unread.extend(self.unread.iter().copied().filter(|&i| i < from).map(|i| self.entries[i].post).filter(|&post| post > 0));
        if !unread.is_empty() {
            let listed = self.inbox_post_ids();
            unread.retain(|post| listed.contains(post));
        }
        InboxHistory { after: self.inbox_history.after, unread, ..Default::default() }
    }
}
