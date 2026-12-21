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

//! Close a changed definition's saved approval in this process before trying
//! to remove it from settings. No state lock is held during file I/O.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use super::{mcp_config, title};

static BLOCKED: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

struct Entry {
    dir: PathBuf,
    server: String,
    registration: String,
    tool: String,
    hash: String,
    state: State,
}

enum State {
    Writing,
    Pending,
    // Keep the entry until a person saves a new grant. A concurrent caller
    // can still hold a snapshot of the removed grant.
    Removed(Arc<()>),
}

fn entries() -> MutexGuard<'static, Vec<Entry>> {
    BLOCKED.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(super) struct Key<'a> {
    dir: &'a Path,
    server: &'a str,
    registration: &'a str,
    tool: &'a str,
    hash: &'a str,
}

impl<'a> Key<'a> {
    pub(super) fn new(dir: &'a Path, server: &'a str, registration: &'a str, tool: &'a str, hash: &'a str) -> Self {
        Self { dir, server, registration, tool, hash }
    }

    fn matches(&self, e: &Entry) -> bool {
        e.dir == self.dir && e.server == self.server && e.registration == self.registration && e.tool == self.tool && e.hash == self.hash
    }

    pub(super) fn blocked(&self) -> bool {
        entries().iter().any(|e| self.matches(e))
    }

    fn verify_dir(&self, dir: &Path) -> io::Result<()> {
        if crate::platform::paths::canonical(dir)? != self.dir {
            return Err(io::Error::other("the MCP settings directory changed"));
        }
        Ok(())
    }

    /// Attempt once. Without a newly changed definition, retry only a failed write.
    pub(super) fn withdraw(&self, dir: &Path, changed: bool) -> Option<String> {
        let warned = {
            let mut blocked = entries();
            match blocked.iter_mut().find(|e| self.matches(e)) {
                Some(e) => {
                    let warned = match e.state {
                        State::Writing => return None,
                        State::Pending => true,
                        State::Removed(_) if !changed => return None,
                        State::Removed(_) => false,
                    };
                    e.state = State::Writing;
                    warned
                }
                None if !changed => return None,
                None => {
                    blocked.push(Entry {
                        dir: self.dir.into(),
                        server: self.server.into(),
                        registration: self.registration.into(),
                        tool: self.tool.into(),
                        hash: self.hash.into(),
                        state: State::Writing,
                    });
                    false
                }
            }
        };
        let removed = self.verify_dir(dir).and_then(|()| mcp_config::revoke_matching(dir, self.server, self.tool, Some((self.registration, self.hash))));
        if let Some(e) = entries().iter_mut().find(|e| self.matches(e)) {
            e.state = if removed.is_ok() { State::Removed(Arc::new(())) } else { State::Pending };
        }
        match removed {
            Ok(_) if warned => Some(format!("Removed the Always Allow approval for {}.", title(self.server, self.tool))),
            Err(e) if !warned => {
                crate::log!("collab: cannot remove a changed MCP tool's approval: {e}");
                Some(format!(
                    "Could not remove the Always Allow approval for {}. Revoke it before you restart collab: collab mcp-server revoke {} {}",
                    title(self.server, self.tool),
                    self.server,
                    self.tool.escape_debug(),
                ))
            }
            _ => None,
        }
    }

    pub(super) fn save(&self, dir: &Path) -> io::Result<()> {
        self.verify_dir(dir)?;
        let failed = || io::Error::other("Collab could not remove the old MCP approval yet.");
        let previous = match entries().iter().find(|e| self.matches(e)).map(|e| &e.state) {
            Some(State::Removed(tag)) => Some(Arc::clone(tag)),
            Some(_) => return Err(failed()),
            None => None,
        };
        let eligible = |blocked: &[Entry]| match (blocked.iter().enumerate().find(|(_, e)| self.matches(e)), &previous) {
            (None, None) => Ok(None),
            (Some((i, e)), Some(tag)) if matches!(&e.state, State::Removed(current) if Arc::ptr_eq(tag, current)) => Ok(Some(i)),
            _ => Err(failed()),
        };
        // Recheck under the settings lock: otherwise a save that started
        // before a withdrawal could write after that withdrawal succeeded.
        mcp_config::allow_always(dir, self.server, self.registration, self.tool, self.hash, || eligible(&entries()).map(drop))?;
        let mut blocked = entries();
        if let Some(i) = eligible(&blocked)? {
            blocked.swap_remove(i);
        }
        Ok(())
    }
}
