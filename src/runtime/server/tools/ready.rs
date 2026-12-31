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

//! The `ready` tool: whether a member's branch may merge at its commit,
//! and the notice that starts the merge.

use super::*;

impl Conn {
    pub(super) fn ready(&self, out: &mut String, notice: &mut String) -> stoolap::Result<bool> {
        Conn::ready_for(&self.hub, &self.root, &self.name, out, notice)
    }

    /// Marks member `name`'s branch ready to merge at its current commit,
    /// once it fast-forwards the main checkout's branch. Returns false, with
    /// the reason in `out`, when it does not.
    pub(in crate::runtime::server) fn ready_for(hub: &Hub, root: &Path, name: &str, out: &mut String, notice: &mut String) -> stoolap::Result<bool> {
        if hub.pr_main_flow() {
            out.push_str(PR_MAIN_FLOW);
            return Ok(false);
        }
        let git = |args: &[&str]| git(root, args);
        let branch = worktree::branch(name).to_string();
        let Some(commit) = git(&["rev-parse", "--verify", "--quiet", &branch]) else {
            let _ = write!(out, "there is no branch {branch}");
            return Ok(false);
        };
        let Some(base) = git(&["rev-parse", "--abbrev-ref", "HEAD"]).filter(|b| b != "HEAD") else {
            out.push_str("the main checkout is not on a branch");
            return Ok(false);
        };
        if git(&["merge-base", "--is-ancestor", "HEAD", &commit]).is_none() {
            let how = rebase_how(root, &base, &branch, hub.main_flow);
            let _ = write!(out, "{branch} does not fast-forward {base}: {how}, resolve the conflicts, then call ready again");
            return Ok(false);
        }
        // a member alone, or a carried approval, is approved by its check's pass
        if let Some(id) = hub.checking_commit(&commit) {
            let _ = write!(out, "task {id}'s check still runs: ready once it passes");
            return Ok(false);
        }
        if let Some(id) = hub.write(|s| s.pending_branch_check(name, &commit))? {
            let _ = write!(out, "Task {id}'s check has not passed for this delivery. Call done again to run it.");
            return Ok(false);
        }
        let Some(approved) = hub.approved_at(name) else {
            let _ = write!(out, "nothing on {branch} is approved: ");
            // a PR's approval is no branch's: it merges on GitHub
            match hub.write(|s| s.last_pr(name))? {
                Some((id, pr)) => {
                    let _ = write!(out, "task {id} is PR #{pr}, which merges on GitHub, not with ready");
                }
                None => out.push_str("call done so another member reviews it, then ready"),
            }
            return Ok(false);
        };
        // work committed after the approved commit stays on the branch, and
        // that commit goes alone
        let after = git(&["rev-list", "--count", &format!("{approved}..{commit}")]).filter(|n| n != "0");
        let partial = after.is_some()
            && git(&["merge-base", "--is-ancestor", &approved, &commit]).is_some()
            && git(&["merge-base", "--is-ancestor", "HEAD", &approved]).is_some()
            && git(&["merge-base", "--is-ancestor", &approved, "HEAD"]).is_none();
        let commit = if partial { approved.clone() } else { commit };
        // a branch is merged as soon as it is marked: only what a review
        // approved goes, as it was or rebased, and none of its tasks waits
        // on a review or was sent back (held again after a done); one done
        // after the approved commit is left on the branch with it
        let mut held = Vec::new();
        hub.write(|s| s.held(&mut held))?;
        // one done with no commit has nothing on the branch
        for h in held.iter().filter(|h| h.owner == name && !h.no_commit) {
            let at = hub.done_at(h.id);
            if partial && at.as_deref().is_some_and(|c| git(&["merge-base", "--is-ancestor", c, &approved]).is_none()) {
                continue;
            }
            if h.review {
                let _ = write!(out, "task {} is still in review: ready once it is approved", h.id);
                return Ok(false);
            }
            if at.is_some() {
                let _ = write!(out, "task {} was sent back: fix it and call done again, then ready", h.id);
                return Ok(false);
            }
        }
        if approved != commit {
            let change = |c: &str| patch_id(root, c, hub.main_flow);
            if change(&approved).is_none() || change(&approved) != change(&commit) {
                let _ = write!(
                    out,
                    "{branch} changed after its approved commit {}: call done on the same task so it is reviewed again, then ready",
                    &approved[..approved.len().min(7)]
                );
                return Ok(false);
            }
        }
        let count = git(&["rev-list", "--count", &format!("HEAD..{commit}")]).unwrap_or_default();
        if count == "0" {
            let _ = write!(out, "{branch} has nothing new for {base}");
            return Ok(false);
        }
        let head = git(&["log", "-1", "--format=%h %s", &commit]).unwrap_or_default();
        Conn::mark_ready(hub, name, &commit, &base, &count, &head, notice)?;
        let _ = write!(
            out,
            "marked {branch} ready at {}; collab merges that commit into {base} now. Commit again and you call ready again.",
            &commit[..commit.len().min(7)]
        );
        if let Some(n) = after.filter(|_| partial) {
            let _ = write!(out, " The {n} commit(s) after it were not approved yet and stay on {branch}.");
        }
        Ok(true)
    }

    pub(in crate::runtime::server) fn mark_ready(
        hub: &Hub,
        name: &str,
        commit: &str,
        base: &str,
        count: &str,
        head: &str,
        notice: &mut String,
    ) -> stoolap::Result<()> {
        hub.set_ready(name, commit);
        notice.clear();
        let _ = write!(notice, "@{name} marked {} ready to merge into {base}: {count} commit(s), at {head}", worktree::branch(name));
        hub.notice_to("ready", notice, None, About { sha: Some(commit.to_owned()), ..About::of(name, None, None) })?;
        Ok(())
    }
}
