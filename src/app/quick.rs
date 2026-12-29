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
use hub::{MemberState, QuickCall, QuickSource, QuickTask};

#[derive(Default)]
pub(super) struct State {
    probing: bool,
    stop: Arc<AtomicBool>,
}

impl State {
    pub(super) fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        *self = Self::default();
    }
}

impl App {
    pub(super) fn submit_quick(&mut self, text: &str, author: String) {
        self.hub.resume_idle_tasks();
        self.resume_quick();
        let first = text.lines().next().unwrap_or_default();
        let end = first.floor_char_boundary(128);
        let title = if end < first.len() { format!("{}…", &first[..end]) } else { first.to_owned() };
        let source = Some(QuickSource::Direct(text.to_owned()));
        let task = QuickTask { title, author, accept: String::new(), parent: None, follows: None, seen: i64::MAX, source };
        self.probe_quick(Some(task));
    }

    pub(super) fn quick_call(&self, call: QuickCall) {
        let (managed, available) = self.quick_members();
        let result = self.hub.add_quick(call.task, &managed, &available, call.ahead.as_deref(), || call.stop.load(Ordering::Acquire));
        let _ = call.reply.send(result);
    }

    pub(crate) fn dispatch_quick(&mut self) {
        if self.hub.quick_due() && self.reports_enabled() && !self.commands.quick.probing {
            self.probe_quick(None);
        }
    }

    fn probe_quick(&mut self, task: Option<QuickTask>) {
        let stop = self.commands.quick.stop.clone();
        let (managed, available) = self.quick_members();
        if task.is_none() && !managed.is_empty() && available.is_empty() {
            return;
        }
        if available.is_empty() || self.tx.is_none() {
            let ahead = (!available.is_empty()).then(|| hub::quick_ahead(&self.paths.root, &|| false)).flatten();
            return self.quick_ready(task, ahead, stop);
        }
        let queued = task.is_none();
        let root = self.paths.root.clone();
        if let Some(tx) = self.tx.clone() {
            match self.event_workers.spawn("quick-branches", move |closing| {
                let ahead = hub::quick_ahead(&root, &|| stop.load(Ordering::Acquire) || closing.load(Ordering::Acquire));
                let _ = tx.send(Ev::QuickReady(task, ahead, stop));
            }) {
                Ok(()) => self.commands.quick.probing |= queued,
                Err(e) => self.error(format!("could not check branches for a quick task: {e}")),
            }
        }
    }

    pub(super) fn quick_ready(&mut self, task: Option<QuickTask>, ahead: Option<String>, stop: Arc<AtomicBool>) {
        if stop.load(Ordering::Acquire) {
            return;
        }
        let (managed, available) = self.quick_members();
        if let Some(task) = task {
            if let Err(e) = self.hub.add_quick(task, &managed, &available, ahead.as_deref(), || stop.load(Ordering::Acquire)) {
                self.error(e);
            }
        } else {
            self.commands.quick.probing = false;
            if self.reports_enabled()
                && let Err(e) = self.hub.dispatch_quick(&managed, &available, ahead.as_deref())
            {
                self.error(format!("could not give a quick task to a writer: {e}"));
            }
        }
    }

    pub(super) fn resume_quick(&mut self) {
        let mut ready = Vec::new();
        self.held.retain_mut(|(name, id, text)| {
            let send = crate::runtime::wake::is_quick(text) && !self.hub.quick_blocked(name);
            if send {
                ready.push((std::mem::take(name), *id, std::mem::take(text)));
            }
            !send
        });
        for (name, id, text) in ready {
            if let Some(i) = agents::find(&self.agents, &name) {
                self.tell(i, id, text);
            }
        }
        self.dispatch_quick();
    }

    fn quick_members(&self) -> (Vec<String>, Vec<String>) {
        let mut managed = Vec::new();
        let mut available = Vec::new();
        for a in self.agents.iter().filter(|a| !a.removed && a.project_blocked.is_none()) {
            if matches!(a.harness, harness::Kind::OpenAi | harness::Kind::Others)
                && let Some(session) = a.session.as_deref()
                && !self.hub.read(|s| s.prompt_of(session)).is_ok_and(|saved| saved.is_some_and(|(prompt, _)| prompt.contains(crate::runtime::mcp::QUICK_RULE)))
            {
                continue;
            }
            managed.push(a.name.clone());
            if self.reports_enabled()
                && !a.is_busy()
                && !a.planning
                && !a.limited
                && !a.signed_out
                && !a.ending
                && !a.has_jobs()
                && !a.has_queued_posts()
                && !self.held.iter().any(|(name, ..)| *name == a.name)
            {
                available.push(a.name.clone());
            }
        }
        (managed, available)
    }
}
