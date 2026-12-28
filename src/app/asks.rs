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

//! The asks table's writer. The interface hands each card shown and each
//! answer to a thread of its own, which waits for the group's lock: a card
//! opens and its answer goes on while another holds it.

use std::collections::HashMap;
use std::sync::{Arc, mpsc};
use std::thread;

use super::{AGY_COMMAND_ANSWERS, ANSWERS, App, MCP_ANSWERS, RULE_ANSWERS, secrets};
use crate::runtime::hub::{Hub, cut};

pub(super) const BROWSER_SCOPE: &str = "Allow once: until this member's browser closes. Always allow: saved for this project.";

enum Kept {
    Shown {
        hub: Arc<Hub>,
        key: u64,
        member: String,
        tool: String,
        line: String,
        source: &'static str,
        why: String,
    },
    Settled {
        hub: Arc<Hub>,
        key: u64,
        outcome: &'static str,
    },
    #[cfg(test)]
    Flushed(mpsc::Sender<()>),
}

/// The interface's end of the writer: it starts with the first card.
#[derive(Default)]
pub(super) struct Log {
    tx: Option<mpsc::Sender<Kept>>,
    writer: Option<thread::JoinHandle<()>>,
    next: u64,
}

impl Log {
    /// A card shown to the person: the key its answer goes with.
    pub(super) fn shown(&mut self, hub: &Arc<Hub>, member: &str, tool: &str, line: &str, source: &'static str, why: &str) -> u64 {
        self.next += 1;
        let key = self.next;
        self.send(Kept::Shown { hub: hub.clone(), key, member: member.into(), tool: tool.into(), line: line.into(), source, why: why.into() });
        key
    }

    /// The answer of the card shown with `key`.
    pub(super) fn settled(&mut self, hub: &Arc<Hub>, key: u64, outcome: &'static str) {
        self.send(Kept::Settled { hub: hub.clone(), key, outcome });
    }

    /// Ends the writer's queue: the thread to join before the database
    /// closes, once it kept all it was given.
    pub(super) fn close(&mut self) -> Option<thread::JoinHandle<()>> {
        self.tx = None;
        self.writer.take()
    }

    fn send(&mut self, kept: Kept) {
        let tx = self.tx.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel();
            self.writer = Some(thread::spawn(crate::platform::log::inherit(move || write(rx))));
            tx
        });
        if tx.send(kept).is_err() {
            crate::log!("the asks writer stopped: an ask was not kept");
        }
    }

    /// Waits until the writer kept all it was given.
    #[cfg(test)]
    pub(super) fn flush(&mut self) {
        let (done, wait) = mpsc::channel();
        self.send(Kept::Flushed(done));
        wait.recv().expect("the asks writer");
    }
}

fn write(rx: mpsc::Receiver<Kept>) {
    // key → row, while the card waits for its answer
    let mut rows = HashMap::new();
    for kept in rx {
        match kept {
            Kept::Shown { hub, key, member, tool, line, source, why } => {
                let kept = |text: &str, n| cut(&secrets::mask(&without_queries(text)), n);
                // Browser asks carry a canonical origin only. Do not hide part of its host.
                let input = if source == "browser" { line } else { kept(&line, 200) };
                let (tool, reason) = (kept(&tool, 200), kept(&why, 500));
                match hub.read(|s| s.ask_shown(&member, &tool, &input, source, &reason)) {
                    Ok(row) => {
                        rows.insert(key, row);
                    }
                    Err(e) => crate::log!("could not keep @{member}'s ask: {e}"),
                }
            }
            Kept::Settled { hub, key, outcome } => {
                if let Some(row) = rows.remove(&key)
                    && let Err(e) = hub.read(|s| s.ask_settled(row, outcome))
                {
                    crate::log!("could not keep the answer of ask {row}: {e}");
                }
            }
            #[cfg(test)]
            Kept::Flushed(done) => {
                let _ = done.send(());
            }
        }
    }
}

/// `s` with each URL's query and fragment cut off, as they can carry a
/// sign-in return's code and state or an access token.
fn without_queries(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find("://") {
        let end = rest[at..].find(|c: char| c.is_whitespace() || "\"'<>`".contains(c)).map_or(rest.len(), |n| at + n);
        match rest[at..end].find(['?', '#']) {
            Some(q) => {
                out.push_str(&rest[..at + q]);
                out.push('…');
            }
            None => out.push_str(&rest[..end]),
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

impl App {
    /// The oldest ask's answers, with the scope of any saved approval.
    pub(crate) fn answers(&self) -> &'static [(&'static str, bool, bool)] {
        let Some(e) = self.asks.front().map(|&ix| &self.entries[ix]) else { return &ANSWERS };
        let Some(ask) = &e.ask else { return &ANSWERS };
        if ask.group_commands {
            AGY_COMMAND_ANSWERS.as_slice()
        } else if ask.browser {
            &ANSWERS
        } else if ask.mcp {
            &MCP_ANSWERS
        } else if ask.outside || ask.rule.is_some() || e.agent.is_some_and(|i| !self.agents[i].harness.features().always_allow) {
            &RULE_ANSWERS
        } else {
            &ANSWERS
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_keeps_no_query_nor_fragment() {
        let s = "WebFetch https://example.com/cb?code=FAKECODE123&state=FAKESTATE \
                 http://localhost:1455/auth#access_token=FAKETOKEN and https://example.com/docs";
        assert_eq!(without_queries(s), "WebFetch https://example.com/cb… http://localhost:1455/auth… and https://example.com/docs");
        assert_eq!(without_queries("{\"url\":\"https://x.dev/a?k=v\"}"), "{\"url\":\"https://x.dev/a…\"}");
        assert_eq!(without_queries("no url ?here"), "no url ?here");
    }
}
