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

//! The checks that a restart cut short: which deliveries still wait for
//! one, and their start at the delivered commit.

use super::*;

/// Runs the checks that a restart cut short, at the delivered commit. A
/// reviewer that did not read its wake before the restart gets the receipt
/// with it now.
pub fn resume_checks(hub: &Arc<Hub>, root: &Arc<Path>, data: &Arc<Path>) {
    match hub.read(Session::unread_reviews) {
        Ok(unread) => unread.iter().for_each(|(id, reviewer)| hub.change_due(*id, reviewer)),
        Err(e) => crate::log!("collab: could not read the reviews that wait: {e}"),
    }
    if let Err(e) = resume_deliveries(hub, root, data) {
        crate::log!("collab: the checks to run again: {e}");
    }
    if let Err(e) = hub.read(Session::close_lost_receipts) {
        crate::log!("collab: could not end the receipts of checks that do not run again: {e}");
    }
}

fn resume_deliveries(hub: &Arc<Hub>, root: &Arc<Path>, data: &Arc<Path>) -> stoolap::Result<()> {
    for (id, owner, reviewer) in hub.write(|s| s.pending_deliveries())? {
        if let Some((number, Some(check))) = hub.write(|s| s.delivery(id))? {
            if check.passed {
                continue;
            }
            let (cmd, carry) =
                serde_json::from_str(&check.commands).unwrap_or_else(|e| (Checks::Unreadable(format!("Could not read the delivered check: {e}")), false));
            let rows = check_receipt(Some(&cmd), hub.read(|s| s.no_commit(id))?);
            let tree = tree_of(root, &check.sha);
            let receipt = ReceiptRows { sha: Some(&check.sha), tree: tree.as_deref(), rows: &rows };
            hub.write_receipt(id, |s| s.rearm_receipt(id, number, &receipt).map(|()| true));
            PendingCheck::new(hub.clone(), id, check.sha, owner, Some(number)).start(root.clone(), data.clone(), cmd, reviewer, carry);
        }
    }
    let (mut held, mut approved, mut done_at) = (Vec::new(), Vec::new(), Vec::new());
    hub.write(|s| s.held(&mut held).and_then(|()| s.commits(&mut approved, &mut done_at)))?;
    for h in held {
        if !h.review || hub.write(|s| s.delivery(h.id))?.is_some() {
            continue;
        }
        // Old no-commit deliveries did not store the checkout SHA.
        let commit = match done_at.iter().find(|(id, _)| *id == h.id) {
            Some((_, c)) => c.clone(),
            None if h.no_commit => {
                let Some(c) = git(root, &["rev-parse", "--verify", "--quiet", "HEAD"]) else { continue };
                c
            }
            None => continue,
        };
        if hub.write(|s| s.passed(h.id, &commit))? {
            continue;
        }
        let Some(cmd) = task_checks(hub, data, h.id, !h.no_commit) else { continue };
        resume_legacy(hub, root, data, h.id, commit, cmd, h.owner, h.reviewer, false)?;
    }
    for (id, owner) in hub.write(|s| s.legacy_solo_checks())? {
        let Some(commit) = git(root, &["rev-parse", "--verify", "--quiet", "HEAD"]) else { continue };
        let Some(cmd) = task_checks(hub, data, id, false) else { continue };
        resume_legacy(hub, root, data, id, commit, cmd, owner, None, false)?;
    }
    // and a rebase's whose approval waits on it: a done task its branch is
    // at, not yet approved there
    for (id, commit) in &done_at {
        let Ok(Some((status, Some(owner), ..))) = hub.write(|s| s.task(*id)) else { continue };
        if status != "done"
            || hub.write(|s| s.delivery(*id))?.is_some()
            || hub.approved_at(&owner).as_deref() == Some(commit)
            || git(root, &["rev-parse", "--verify", "--quiet", &worktree::branch(&owner).to_string()]).as_deref() != Some(commit)
            || hub.write(|s| s.passed(*id, commit))?
            // one merged already is past checking
            || on_main(hub, root, commit, Asked::Itself, WORKTREE_LIMIT, &|| hub.is_stopping()) == Some(true)
        {
            continue;
        }
        let Some(cmd) = task_checks(hub, data, *id, true) else { continue };
        resume_legacy(hub, root, data, *id, commit.clone(), cmd, owner, None, true)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn resume_legacy(
    hub: &Arc<Hub>,
    root: &Arc<Path>,
    data: &Arc<Path>,
    id: i64,
    commit: String,
    mut cmd: Checks,
    owner: String,
    reviewer: Option<String>,
    carry: bool,
) -> stoolap::Result<()> {
    let record = cmd
        .record(carry)
        .or_else(|why| {
            cmd = Checks::Unreadable(why);
            cmd.record(carry)
        })
        .map_err(stoolap::Error::internal)?;
    let number = arm_check(hub, root, id, &commit, &cmd, &record, false)?;
    crate::log!("collab: rerun task {id}'s check: no pass matches the saved delivery");
    PendingCheck::new(hub.clone(), id, commit, owner, Some(number)).start(root.clone(), data.clone(), cmd, reviewer, carry);
    Ok(())
}
