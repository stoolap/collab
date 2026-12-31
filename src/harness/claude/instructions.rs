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

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::harness::native::prompt::{AGENTS_HEAD, PROJECT_DOC_MAX};
use crate::platform::paths::{Paths, canonical, whole};
use crate::trust::{self, Snapshot};

const NAMES: [&str; 2] = ["CLAUDE.md", "AGENTS.md"];

/// A worktree's own instruction file or link takes precedence. Claude Code
/// can also see CLAUDE.md above the worktree, including a user's custom link.
pub(super) fn source(paths: &Paths, cwd: &Path, stopped: &dyn Fn() -> bool) -> io::Result<Option<Source>> {
    if paths.shared() {
        return Ok(None);
    }
    let root = canonical(&paths.root)?;
    let cwd = canonical(cwd)?;
    if cwd == root || trust::checkout(&cwd)?.as_ref() != Some(&root) {
        return Ok(None);
    }
    if NAMES.into_iter().any(|name| exists(&cwd.join(name))) {
        return Ok(None);
    }
    candidate(root, &cwd, stopped)
}

fn exists(path: &Path) -> bool {
    !matches!(path.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound)
}

fn candidate(root: PathBuf, cwd: &Path, stopped: &dyn Fn() -> bool) -> io::Result<Option<Source>> {
    for name in NAMES {
        let path = root.join(name);
        if exists(&path) && !trust::tracked(&root, name, stopped)? {
            let inherited = canonical(&path)
                .is_ok_and(|target| cwd.ancestors().skip(1).any(|parent| canonical(&parent.join("CLAUDE.md")).is_ok_and(|path| path == target)));
            return Ok(Some(Source { root, name, inherited }));
        }
    }
    Ok(None)
}

/// Review the actual fallback, or that of a prospective first worktree.
pub(crate) fn review(paths: &Paths, cwd: &Path, first_worktree: bool, stopped: &dyn Fn() -> bool) -> io::Result<Option<Snapshot>> {
    let source = if first_worktree && !paths.shared() && paths.root.join(".git").is_dir() {
        candidate(canonical(&paths.root)?, &paths.data.join("worktrees/member"), stopped)?
    } else {
        source(paths, cwd, stopped)?
    };
    source.filter(|source| !source.inherited).map(|source| source.snapshot()).transpose().map(Option::flatten)
}

pub(super) struct Source {
    root: PathBuf,
    name: &'static str,
    inherited: bool,
}

impl Source {
    fn snapshot(&self) -> io::Result<Option<Snapshot>> {
        trust::instructions(&self.root, Path::new(self.name))
    }
}

#[derive(Default, Deserialize, Serialize)]
struct Delivery {
    session: String,
    digest: String,
    sent: bool,
}

pub(super) struct Pending {
    digest: String,
    sent: bool,
    compactions: u64,
}

pub(super) struct State {
    source: Source,
    paths: Paths,
    receipt: PathBuf,
    delivery: Delivery,
    compactions: u64,
    stopped: Arc<AtomicBool>,
    notify: Box<dyn Fn(&str) + Send + Sync>,
}

impl State {
    pub(super) fn new(
        source: Source,
        paths: &Paths,
        name: &str,
        resume: Option<&str>,
        stopped: Arc<AtomicBool>,
        notify: impl Fn(&str) + Send + Sync + 'static,
    ) -> Self {
        let receipt = paths.data.join(format!("{name}.checkout-instructions"));
        let delivery = resume
            .and_then(|session| {
                let saved: Delivery = serde_json::from_slice(&std::fs::read(&receipt).ok()?).ok()?;
                (saved.session == session).then_some(saved)
            })
            .unwrap_or_default();
        Self { source, paths: paths.clone(), receipt, delivery, compactions: 0, stopped, notify: Box::new(notify) }
    }

    pub(super) fn prepare(&self, line: &mut serde_json::Value, stopped: &dyn Fn() -> bool) -> io::Result<Option<Pending>> {
        let Some(snapshot) = self.source.snapshot()? else { return Ok(None) };
        let digest = snapshot.key.to_string();
        if self.delivery.digest == digest && self.delivery.sent {
            return Ok(None);
        }
        let changed = self.delivery.digest != digest;
        let inherited = self.source.inherited;
        let approved = !inherited && trust::Records::load(&self.paths)?.contains(snapshot.key);
        if !approved && !changed {
            return Ok(None);
        }
        if trust::tracked(&self.source.root, self.source.name, &|| stopped() || self.stopped.load(Ordering::Relaxed))? {
            return Ok(None);
        }
        let pending = Pending { digest, sent: approved || inherited, compactions: self.compactions };
        if inherited && (!changed || self.delivery.digest.is_empty()) {
            // Claude Code loads the link. Record the baseline without adding any text.
            return Ok(Some(pending));
        }
        let file = &snapshot.files[0];
        let path = file.path.display().to_string().escape_debug().to_string();
        let mut text = line["message"]["content"].as_str().unwrap_or_default().to_owned();
        text.push_str("\n\n");
        if changed && !self.delivery.digest.is_empty() {
            text.push_str(&format!("[collab] Project instructions changed: {path}.\n\n"));
        }
        if approved {
            let bytes = &file.bytes[..file.bytes.len().min(PROJECT_DOC_MAX)];
            let doc = match std::str::from_utf8(bytes) {
                Ok(doc) => doc,
                Err(e) => std::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap_or_default(),
            };
            if self.source.name == "AGENTS.md" {
                text.push_str(AGENTS_HEAD.trim_start());
            } else {
                text.push_str("The project's own instructions (its CLAUDE.md):\n\n");
            }
            text.push_str(doc);
            text.push_str("\n\n");
        } else if !inherited {
            text.push_str("[collab] The new project instructions require the user's approval.\n\n");
            (self.notify)(&format!("Project instructions not approved: {path}. Restart collab to review repository trust."));
        }
        line["message"]["content"] = text.into();
        Ok(Some(pending))
    }

    pub(super) fn written(&mut self, pending: Pending) {
        self.delivery.digest = pending.digest;
        self.delivery.sent = pending.sent && pending.compactions == self.compactions;
        self.save();
    }

    pub(super) fn session(&mut self, id: &str) {
        if self.delivery.session != id {
            self.delivery.session = id.to_owned();
            self.save();
        }
    }

    pub(super) fn compacted(&mut self) {
        self.compactions += 1;
        self.delivery.sent = false;
        self.save();
    }

    fn save(&self) {
        if !self.delivery.session.is_empty()
            && !self.delivery.digest.is_empty()
            && let Err(e) = serde_json::to_string(&self.delivery).map_err(io::Error::other).and_then(|text| whole(&self.receipt, &text))
        {
            crate::log!("collab: cannot record project instruction delivery: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }

    fn setup() -> (tempfile::TempDir, Paths, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path()).unwrap().join("checkout");
        let data = root.with_file_name("data");
        let cwd = data.join("worktrees/tester");
        fs::create_dir(&root).unwrap();
        fs::create_dir_all(cwd.parent().unwrap()).unwrap();
        git(&root, &["init", "-q"]);
        git(&root, &["-c", "user.name=Test", "-c", "user.email=test@example.test", "commit", "--allow-empty", "-qm", "seed"]);
        git(&root, &["worktree", "add", "--detach", cwd.to_str().unwrap()]);
        (tmp, Paths { root, data, dsn: String::new(), sock: PathBuf::new() }, cwd)
    }

    #[test]
    fn claude_checkout_instructions_respect_the_worktree_and_git_index() {
        let (_tmp, paths, cwd) = setup();
        let stopped = || false;
        assert!(review(&paths, &cwd, false, &stopped).unwrap().is_none());
        fs::write(paths.root.join("AGENTS.md"), "agents").unwrap();
        fs::write(paths.root.join("CLAUDE.md"), "claude").unwrap();
        let found = review(&paths, &cwd, false, &stopped).unwrap().unwrap();
        assert_eq!(found.files[0].bytes, b"claude");
        git(&paths.root, &["add", "CLAUDE.md"]);
        let found = review(&paths, &cwd, false, &stopped).unwrap().unwrap();
        assert_eq!(found.files[0].bytes, b"agents");
        fs::write(cwd.join("AGENTS.md"), "member's own").unwrap();
        assert!(review(&paths, &cwd, false, &stopped).unwrap().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn claude_checkout_instructions_report_changes_to_an_inherited_link_once() {
        let (_tmp, paths, cwd) = setup();
        let path = paths.root.join("AGENTS.md");
        fs::write(&path, "LINKED RULE").unwrap();
        let link = cwd.parent().unwrap().join("CLAUDE.md");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        let resume = |session| {
            State::new(source(&paths, &cwd, &|| false).unwrap().unwrap(), &paths, "tester", session, Arc::default(), |_| panic!("no approval needed"))
        };
        let wake = |state: &mut State| {
            let mut line = super::super::user("ordinary wake");
            if let Some(pending) = state.prepare(&mut line, &|| false).unwrap() {
                state.written(pending);
            }
            line["message"]["content"].as_str().unwrap().to_owned()
        };
        assert!(review(&paths, &cwd, false, &|| false).unwrap().is_none());
        assert!(review(&paths, &paths.root, true, &|| false).unwrap().is_none());
        let mut state = resume(None);
        state.session("old");
        assert_eq!(wake(&mut state), "ordinary wake");
        fs::write(&path, "CHANGED LINKED RULE").unwrap();
        let mut state = resume(Some("old"));
        assert_eq!(wake(&mut state), format!("ordinary wake\n\n[collab] Project instructions changed: {}.\n\n", path.display()));
        assert_eq!(wake(&mut state), "ordinary wake");
        state.compacted();
        assert_eq!(wake(&mut state), "ordinary wake");
        assert_eq!(fs::read_link(link).unwrap(), path);
    }

    #[test]
    fn claude_checkout_instructions_append_only_approved_text_and_record_success() {
        let (_tmp, paths, cwd) = setup();
        let path = paths.root.join("AGENTS.md");
        fs::write(&path, "FIRST RULE").unwrap();
        fs::write(cwd.parent().unwrap().join("CLAUDE.md"), "UNRELATED PARENT RULE").unwrap();
        let state = |resume| State::new(source(&paths, &cwd, &|| false).unwrap().unwrap(), &paths, "tester", resume, Arc::default(), |_| {});
        let prepare = |state: &State| {
            let mut line = super::super::user("ordinary wake");
            let pending = state.prepare(&mut line, &|| false).unwrap();
            (line["message"]["content"].as_str().unwrap().to_owned(), pending)
        };
        let approve = || trust::Records::approve(&paths, [review(&paths, &cwd, false, &|| false).unwrap().unwrap().key]).unwrap();
        approve();
        let mut first = state(None);
        first.session("old");
        assert!(prepare(&first).0.ends_with("FIRST RULE\n\n"));
        // The prepared line was not written. Restart still sends it.
        let mut resumed = state(Some("old"));
        resumed.session("old");
        resumed.written(prepare(&resumed).1.unwrap());
        assert_eq!(prepare(&state(Some("old"))).0, "ordinary wake");
        resumed.compacted();
        assert!(prepare(&state(Some("old"))).0.contains("FIRST RULE"));
        assert!(prepare(&state(Some("moved"))).0.contains("FIRST RULE"));

        fs::write(&path, "CHANGED RULE").unwrap();
        let mut resumed = state(Some("old"));
        let (text, pending) = prepare(&resumed);
        assert!(text.contains("Project instructions changed:"));
        assert!(text.contains("AGENTS.md"));
        assert!(!text.contains("CHANGED RULE"));
        resumed.written(pending.unwrap());
        assert_eq!(prepare(&state(Some("old"))).0, "ordinary wake");
        approve();
        let (text, _) = prepare(&state(Some("old")));
        assert!(text.contains("CHANGED RULE"));
        assert!(!text.contains("Project instructions changed:"));
    }

    #[cfg(unix)]
    #[test]
    fn claude_checkout_instructions_reach_task_wake_and_return_after_compaction() {
        use super::super::{COMPACT, Claude, Harness};
        use crate::runtime::member::AgentEvent;
        use std::process::Stdio;
        use std::time::Duration;

        let (_tmp, paths, cwd) = setup();
        fs::write(paths.root.join("AGENTS.md"), "CHECKOUT RULE").unwrap();
        let source = source(&paths, &cwd, &|| false).unwrap().unwrap();
        trust::Records::approve(&paths, [source.snapshot().unwrap().unwrap().key]).unwrap();
        let mut child = Command::new("cat").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let mut claude = Claude::new(child, stdin, "tester").unwrap();
        let state = State::new(source, &paths, "tester", None, claude.gone.clone(), |_| {});
        claude.instructions = Some(Arc::new(std::sync::Mutex::new(state)));
        claude.first = Some(("task-first".into(), Box::new(|text| Ok(format!("TASK RECORD\n\n{text}")))));
        let (tx, rx) = std::sync::mpsc::channel();
        claude
            .listen(stdout, 0, tx, |line| {
                let text = line["message"]["content"].as_str().unwrap_or_default();
                let mut events = Vec::new();
                if line["uuid"] == "task-first" {
                    events.push(AgentEvent::Session("fresh-task".into()));
                }
                if text == COMPACT {
                    events.push(AgentEvent::Compacted { auto: false, before: 1, after: 0, summary: None });
                }
                events.push(AgentEvent::Text(text.to_owned()));
                events
            })
            .unwrap();
        let next = || rx.recv_timeout(Duration::from_secs(5)).unwrap().1;
        claude.send_user("first wake", None).unwrap();
        assert!(matches!(next(), AgentEvent::Session(id) if id == "fresh-task"));
        assert!(matches!(next(), AgentEvent::Text(text) if text.starts_with("TASK RECORD\n\nfirst wake") && text.contains("CHECKOUT RULE")));
        claude.send_user("second wake", None).unwrap();
        assert!(matches!(next(), AgentEvent::Text(text) if text == "second wake"));
        claude.compact().unwrap();
        assert!(matches!(next(), AgentEvent::Compacted { .. }));
        assert!(matches!(next(), AgentEvent::Text(text) if text == COMPACT));
        claude.send_user("after compaction", None).unwrap();
        assert!(matches!(next(), AgentEvent::Text(text) if text.starts_with("after compaction") && text.contains("CHECKOUT RULE")));
    }
}
