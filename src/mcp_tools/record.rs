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

//! One MCP call's steps in a conversation's calls, the same for each
//! provider: its saved approval and warning before the card, its record as
//! started just before its body goes, and as done or unknown after. The
//! provider's adapter keeps the wait for the card, the call's id and the
//! notices.

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use super::{Pinned, run_until};
use crate::store::Session;

/// Call `id` of `full` in conversation `session`; its warning is kept
/// under `scope`, the tool's name or an ACP call's fingerprint.
pub(crate) struct Record<'a> {
    pub pool: &'a crate::mcp::procs::Pool,
    pub store: &'a Session,
    pub session: &'a str,
    pub id: &'a str,
    pub full: &'a str,
    pub scope: &'a str,
}

/// A call's result: whether its effect is unknown, the notice of an
/// approval it withdrew, and whether it was kept as started. `warned`:
/// not sent, as an earlier call's result became unknown before its body
/// went under its saved approval; the person reviews it on a card.
pub(crate) struct Ran {
    pub text: String,
    pub is_error: bool,
    pub uncertain: bool,
    pub notice: Option<String>,
    pub kept: bool,
    pub warned: bool,
}

/// Why a call under a saved approval was not sent: an earlier call's
/// result became unknown. The model reads it.
pub(crate) const WARNED: &str =
    "the result of an earlier call of this tool is unknown. Call the tool again. The person then sees the warning on a card and decides";

impl Record<'_> {
    /// Whether `pinned` runs under its saved approval, and the unknown
    /// earlier call a card warns of; a warning always asks the person.
    pub(crate) fn approval(&self, pinned: &Pinned) -> Result<(bool, Option<String>), String> {
        let warning = self.store.mcp_warning(self.session, self.scope).map_err(|e| format!("Collab cannot read its calls: {e}"))?;
        Ok((pinned.always_allowed() && warning.is_none(), warning))
    }

    /// The person answered a card that showed `warning`: it warns no more.
    pub(crate) fn reviewed(&self, warning: Option<String>) -> Result<(), String> {
        let Some(call) = warning else { return Ok(()) };
        self.store.mcp_reviewed(self.session, self.scope, &call).map_err(|e| format!("Collab cannot keep the approval: {e}"))
    }

    /// Sends `pinned` by `deadline`, kept as started just before its body
    /// goes: `ready` can refuse it there, and `started` follows the record.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run(
        &self,
        dir: &Path,
        pinned: &Pinned,
        stop: &AtomicBool,
        deadline: Instant,
        saved_approval: bool,
        ready: impl FnOnce() -> Result<(), String>,
        started: impl FnOnce(),
    ) -> Ran {
        let (mut kept, mut warned) = (false, false);
        let earlier = || self.store.mcp_called(self.session, pinned.prefix(self.full), self.id);
        let (text, is_error, uncertain, notice) = run_until(
            self.pool,
            dir,
            self.full,
            pinned,
            stop,
            deadline,
            saved_approval,
            || {
                ready()?;
                // an earlier call may have become unknown since `approval`
                if saved_approval && self.store.mcp_warning(self.session, self.scope).map_err(|e| format!("Collab cannot read its calls: {e}"))?.is_some() {
                    warned = true;
                    return Err(WARNED.into());
                }
                self.store.call_started(self.session, self.id, self.full).map_err(|e| e.to_string())?;
                kept = true;
                started();
                Ok(())
            },
            &earlier,
        );
        Ran { text, is_error, uncertain, notice, kept, warned }
    }

    /// Keeps `ran`'s result if it was kept as started: one whose effect is
    /// unknown also warns the next card under `scope`. `notified`: the
    /// model reads the word with this result.
    pub(crate) fn finish(&self, ran: &Ran, notified: bool) -> stoolap::Result<()> {
        if !ran.kept {
            return Ok(());
        }
        if ran.uncertain {
            self.store.mcp_unknown(self.session, self.id, self.scope, &ran.text, notified)
        } else {
            self.store.call_done(self.session, self.id, &ran.text, ran.is_error).map(drop)
        }
    }
}
