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

//! A session's effort on the wire. The request's effort is part of the
//! cached prefix, so on a model that takes `configuration_update` it stays
//! as the context window's first request sent it (the pin), and a change is
//! one item at the conversation's end, as codex sends it (codex-rs
//! core/src/session/reasoning_effort.rs at 3d86e43b). Another model, and
//! each one on the ChatGPT plan, gets the member's effort in the request
//! and no update: one kept in the store is left out.

use super::*;
use crate::harness::openai::models::{level, takes_effort_updates};

/// The default to go back to when the service never said it: OpenAI's
/// reasoning guide gives it for gpt-6.3-astra and gpt-6.1-sol; for the
/// others it is an assumption. The plan's models list says `low`, which is
/// what codex picks, not what a request with no effort gets.
const DEFAULT: &str = "medium";

/// The effort each request of a context window sends.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Pin {
    model: String,
    /// None: no effort is sent, and the service picks.
    sent: Option<&'static str>,
    /// What the service picked then, once an answer said it.
    default: Option<&'static str>,
}

impl Pin {
    /// As the store keeps it: "gpt-6.2-sol - medium", a dash for none.
    fn read(text: &str) -> Option<Self> {
        let mut words = text.split(' ');
        let (model, sent, default) = (words.next()?, words.next()?, words.next()?);
        Some(Self { model: model.to_owned(), sent: level(sent), default: level(default) })
    }

    fn text(&self) -> String {
        format!("{} {} {}", self.model, self.sent.unwrap_or("-"), self.default.unwrap_or("-"))
    }
}

/// How a session's requests carry its effort.
#[derive(Default)]
pub(in crate::harness::openai) struct Efforts {
    pin: Option<Pin>,
    /// The conversation is new or compacted: its next request sets the pin.
    renew: bool,
    /// The service refused an update in this run: none is sent again.
    refused: bool,
}

/// One request's effort.
#[derive(Clone, Copy)]
pub(super) struct Sent<'a> {
    /// The request's own setting.
    pub(super) request: Option<&'a str>,
    /// The level the model works at: the last update's, else the request's.
    pub(super) now: Option<&'a str>,
    /// The conversation's updates go with it; without, they are left out.
    pub(super) updates: bool,
}

impl<'a> Sent<'a> {
    fn plain(effort: Option<&'a str>) -> Self {
        Self { request: effort, now: effort, updates: false }
    }
}

/// The level of the last update in `items`.
fn last_update(items: &[Box<RawValue>]) -> Option<&'static str> {
    items.iter().rev().find_map(|i| store::effort_of(i)).and_then(level)
}

impl Efforts {
    pub(in crate::harness::openai) fn load(store: &Session, session: &str) -> stoolap::Result<Self> {
        Ok(Self { pin: store.effort_pin(session)?.as_deref().and_then(Pin::read), ..Self::default() })
    }

    fn takes(&self, model: &str, route: Route) -> bool {
        !self.refused && takes_effort_updates(model, route)
    }

    /// The effort of a request that changes nothing in the conversation (a
    /// compaction, a side question): as the turns before it sent it, so the
    /// prompt cache serves it; `effort` when they sent none with updates.
    pub(super) fn held<'a>(&self, model: &str, route: Route, effort: Option<&'a str>, items: &[Box<RawValue>]) -> Sent<'a> {
        match self.pin.as_ref().filter(|p| p.model == model && self.takes(model, route)) {
            Some(pin) => Sent { request: pin.sent, now: last_update(items).or(pin.sent), updates: true },
            None => Sent::plain(effort),
        }
    }

    /// A compaction or a new session: the next request sends the member's
    /// effort as its own setting.
    pub(super) fn renew(&mut self) {
        self.renew = true;
    }
}

impl Member<'_> {
    /// The effort set last, also during the turn; a level collab does not
    /// know leaves the turn's.
    fn live_effort<'s>(&self, set: &Settings<'s>) -> Option<&'s str> {
        self.live.effort(set.effort).and_then(|effort| level(&effort).or(set.effort))
    }

    /// The member's effort for a request with no updates. On the billed API
    /// a model that takes none keeps the turn's: a change reads the whole
    /// context again at its price. On the plan the next request has it.
    fn own_effort<'s>(&self, set: &Settings<'s>) -> Option<&'s str> {
        let route = self.login.route();
        if route == Route::Plan || takes_effort_updates(set.model, route) { self.live_effort(set) } else { set.effort }
    }

    /// The effort of the turn's compaction of `items`.
    pub(super) fn held_effort<'s>(&self, set: &Settings<'s>, items: &[Box<RawValue>]) -> Sent<'s> {
        self.efforts.held(set.model, self.login.route(), self.own_effort(set), items)
    }

    /// The effort of the turn's next request, read now: a change since the
    /// last one is kept as an update at the conversation's end, `kept` with
    /// it. None is added after another: an update that no answer followed
    /// stays the last until the conversation goes on.
    pub(super) fn next_effort<'s>(&mut self, set: &Settings<'s>, items: &mut Vec<Box<RawValue>>, kept: &mut usize) -> stoolap::Result<Sent<'s>> {
        let effort = self.own_effort(set);
        if !takes_effort_updates(set.model, self.login.route()) {
            return Ok(Sent::plain(effort));
        }
        let want = effort.and_then(level);
        if self.efforts.refused || want.is_none() != effort.is_none() {
            return Ok(Sent::plain(effort));
        }
        let efforts = &mut *self.efforts;
        let same = efforts.pin.as_ref().filter(|p| p.model == set.model);
        if efforts.renew || same.is_none() {
            let pin = Pin { model: set.model.to_owned(), sent: want, default: same.and_then(|p| p.default) };
            self.store.effort_pin_set(&self.session, Some(&pin.text()))?;
            (efforts.pin, efforts.renew) = (Some(pin), false);
        }
        let Some(pin) = &efforts.pin else { return Ok(Sent::plain(set.effort)) };
        let mut now = last_update(items).or(pin.sent);
        // back to the default: no item says "none", so its level is named
        let target = want.or_else(|| now.map(|_| pin.default.unwrap_or(DEFAULT)));
        if let Some(level) = target
            && now.or(pin.default) != target
            && items.len() == *kept
            && !items.last().is_some_and(|i| store::effort_of(i).is_some())
        {
            let update = store::effort_item(level);
            self.store.items_add(&self.session, std::slice::from_ref(&update))?;
            items.push(update);
            *kept = items.len();
            now = target;
        }
        Ok(Sent { request: pin.sent, now, updates: true })
    }

    /// The service said the level it answered a request with no effort at:
    /// the default to go back to. One not kept is said again by the next
    /// answer.
    pub(super) fn default_effort(&mut self, sent: Sent, said: Option<&'static str>) {
        if let Some(pin) = self.efforts.pin.as_mut().filter(|p| sent.updates && sent.now.is_none() && said.is_some() && p.default != said) {
            let was = std::mem::replace(&mut pin.default, said);
            if self.store.effort_pin_set(&self.session, Some(&pin.text())).is_err() {
                pin.default = was;
            }
        }
    }

    /// Whether a request goes once more without updates: the service
    /// refused them. This run sends none again, and a side question finds
    /// no pin.
    pub(super) fn effort_refused(&mut self, model: &str, sent: Sent, got: &Result<responses::Usage, Error>) -> bool {
        if !sent.updates || !matches!(got, Err(Error::EffortUpdate)) {
            return false;
        }
        crate::log!("openai: @{}: the service refused a configuration_update for {model}; the effort goes in the request until collab starts again", self.name);
        self.efforts.refused = true;
        self.efforts.pin = None;
        if let Err(e) = self.store.effort_pin_set(&self.session, None) {
            crate::log!("openai: @{}: cannot keep that: {e}", self.name);
        }
        true
    }
}
