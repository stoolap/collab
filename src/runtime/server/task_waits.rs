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
use store::{TaskWait, WaitTarget};

pub(super) fn wait_arg(task: Option<i64>, question: Option<i64>) -> Result<Option<TaskWait>, String> {
    match (task, question) {
        (Some(_), Some(_)) => Err("Give only one wait target.".into()),
        (Some(id), None) => Ok(Some(TaskWait::Task(id))),
        (None, Some(id)) => Ok(Some(TaskWait::Reply(id))),
        (None, None) => Ok(None),
    }
}

pub(super) fn wait_is_merged(hub: &Hub, root: &Path, wait: Option<TaskWait>, stop: &dyn Fn() -> bool) -> stoolap::Result<Option<i64>> {
    let Some(TaskWait::Task(id)) = wait else { return Ok(None) };
    let item = hub.read(|s| s.wait_target(id))?;
    Ok(item.filter(|t| merged(root, t, stop)).map(|t| t.id))
}

fn merged(root: &Path, t: &WaitTarget, stop: &dyn Fn() -> bool) -> bool {
    t.pr.is_none()
        && t.status == "done"
        && !t.checking
        && !t.no_commit
        && t.sha.as_deref().is_some_and(|sha| hub::in_head(root, sha, Duration::from_secs(3), stop) == Some(true))
}

fn finish(hub: &Hub, wait: TaskWait, reason: &str, target: Option<&WaitTarget>, live: bool) -> stoolap::Result<()> {
    let ids = hub.read(|s| s.waiting_on(wait))?;
    let writer = if ids.is_empty() { None } else { taker(hub, SYSTEM, true) };
    for id in ids {
        hub.release_task_wait(id, wait, reason, writer.as_deref(), target, live)?;
    }
    Ok(())
}

/// Called after a task closes. A local commit is followed only after a merge.
pub(super) fn task_wait_closed(hub: &Hub, id: i64) -> stoolap::Result<()> {
    if let Some(target) = hub.read(|s| s.wait_target(id))? {
        finish_closed(hub, &target, true)?;
    }
    Ok(())
}

fn finish_closed(hub: &Hub, target: &WaitTarget, live: bool) -> stoolap::Result<()> {
    let id = target.id;
    let why = match target.status.as_str() {
        "dropped" => format!("Task {id} was dropped."),
        "done" if !target.checking && target.pr.is_some() => format!("Task {id} delivered a PR; Collab does not track its merge here."),
        "done" if !target.checking && (target.no_commit || target.sha.is_none()) => format!("Task {id} closed without a commit."),
        _ => return Ok(()),
    };
    finish(hub, TaskWait::Task(id), &why, Some(target), live)
}

pub(super) fn task_wait_merges(hub: &Hub, root: &Path, stop: &dyn Fn() -> bool, live: bool) -> stoolap::Result<()> {
    for target in hub.read(Session::waited_tasks)? {
        if stop() {
            break;
        }
        if merged(root, &target, stop) {
            finish(hub, TaskWait::Task(target.id), &format!("Task {} merged.", target.id), Some(&target), live)?;
        } else {
            finish_closed(hub, &target, live)?;
        }
    }
    Ok(())
}

pub(crate) fn wait_answered(hub: &Hub, author: &str, reply: i64, body: &str) -> stoolap::Result<()> {
    if let Some(question) = hub::reply_target(body).filter(|q| *q < reply)
        && hub.person().as_deref() == Some(author)
    {
        finish(hub, TaskWait::Reply(question), &format!("Read reply #{reply} before starting."), None, true)?;
    }
    Ok(())
}

pub(crate) fn recover_task_waits(hub: &Hub, root: &Path) -> stoolap::Result<()> {
    let start = std::time::Instant::now();
    task_wait_merges(hub, root, &|| hub.is_stopping() || start.elapsed() >= Duration::from_secs(5), false)?;
    if let Some(person) = hub.person() {
        for question in hub.read(Session::waiting_questions)? {
            if let Some(reply) = hub.read(|s| s.wait_replies(question, &person, |body| hub::reply_target(body) == Some(question)))? {
                finish(hub, TaskWait::Reply(question), &format!("Read reply #{reply} before starting."), None, false)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn call(local: &mut Local, tool: &str, args: Value) -> (String, bool) {
        local.call(tool, Some(&serde_json::value::to_raw_value(&args).unwrap()), "1", &AtomicBool::new(false))
    }

    #[test]
    fn task_waits_block_take_and_wake_one_writer_after_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("socket"));
        let (hub, server) = start(&paths).unwrap();
        hub.set_person("robin");
        hub.set_roles(vec![("ann".into(), Role::Advisor), ("bob".into(), Role::Writer)]);
        let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
        let mut bob = Local::join(hub.clone(), &paths, "bob").unwrap();
        assert!(!call(&mut ann, "task", json!({"title":"base"})).1);
        assert!(!call(&mut ann, "task", json!({"title":"follow-up","wait_for_task":1})).1);
        // A part cannot wait for its own parent. Nor can it wait for
        // a task that already waits for its parent.
        for wait in [1, 2] {
            let (out, err) = call(&mut ann, "task", json!({"title":"part","parent":1,"wait_for_task":wait}));
            assert!(err && out.contains("cycle"), "{out}");
        }
        assert_eq!(hub.read(Session::open_leaves).unwrap(), 1);
        let (out, _) = call(&mut bob, "claim", json!({"id":2}));
        assert!(out.contains("Waiting for task 1 to merge") && out.contains("Take another task"), "{out}");
        assert_eq!(hub.read(|s| s.task(2)).unwrap().unwrap().1, None);
        hub.write(|s| s.drop_task(1, "ann", "not needed", &mut String::new())).unwrap();
        // Simulate an exit after the drop write but before it settled waits.
        drop((ann, bob));
        server.close().unwrap();
        drop(hub);
        let (hub, _server) = start(&paths).unwrap();
        hub.set_person("robin");
        hub.set_roles(vec![("ann".into(), Role::Advisor), ("bob".into(), Role::Writer)]);
        let _ann = Local::join(hub.clone(), &paths, "ann").unwrap();
        let mut bob = Local::join(hub.clone(), &paths, "bob").unwrap();
        for _ in 0..2 {
            recover_task_waits(&hub, &paths.root).unwrap();
        }
        let wakes = hub.read(Session::question_deliveries).unwrap();
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].member, "bob");
        assert!(wakes[0].body.contains("dropped"));
        assert_eq!(hub.read(|s| s.task_wait(2)).unwrap(), None);
        assert!(!call(&mut bob, "claim", json!({"id":2})).1);
    }

    #[test]
    fn task_waits_need_a_question_to_the_user_and_its_actual_reply() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("socket"));
        let (hub, _server) = start(&paths).unwrap();
        hub.set_person("robin");
        let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
        let q = hub.post("ann", "question", "@robin Does this fit?").unwrap();
        call(&mut ann, "read", json!({}));
        ann.kept(true);
        let (out, err) = call(&mut ann, "task", json!({"title":"layout","wait_for_reply":q}));
        assert!(!err, "{out}");
        let mut board = String::new();
        hub.board(&mut board).unwrap();
        assert!(board.contains(&format!("Waiting for robin’s answer to #{q}")), "{board}");
        wait_answered(&hub, "robin", q + 10, &format!("I saw re://{q} earlier")).unwrap();
        wait_answered(&hub, "someone", q + 11, &format!("@ann re://{q} yes")).unwrap();
        assert_eq!(hub.read(|s| s.task_wait(1)).unwrap(), Some(TaskWait::Reply(q)));
        let body = format!("@ann re://{q} no, make it shorter");
        let reply = hub.post("robin", "say", &body).unwrap();
        wait_answered(&hub, "robin", reply, &body).unwrap();
        assert_eq!(hub.read(|s| s.task_wait(1)).unwrap(), None);
        let (out, err) = call(&mut ann, "task_wait", json!({"id":1,"wait_for_reply":q}));
        assert!(err && out.contains(&format!("reply #{reply}")), "{out}");
    }

    #[test]
    fn task_waits_clear_on_handoff_and_not_after_a_rejected_edit() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("socket"));
        let (hub, _server) = start(&paths).unwrap();
        hub.set_roles(vec![("ann".into(), Role::Writer), ("advisor".into(), Role::Advisor)]);
        let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
        let mut advisor = Local::join(hub.clone(), &paths, "advisor").unwrap();
        for title in ["base", "next"] {
            assert!(!call(&mut ann, "task", json!({"title":title,"claim":true})).1);
        }
        assert!(!call(&mut ann, "task_wait", json!({"id":2,"wait_for_task":1})).1);
        let (why, rejected) = call(&mut ann, "task_wait", json!({"id":2,"wait_for_task":2}));
        assert!(rejected && why.contains("cycle"));
        assert_eq!(hub.read(|s| s.task_wait(2)).unwrap(), Some(TaskWait::Task(1)));
        for _ in 0..2 {
            assert!(!call(&mut advisor, "task_wait", json!({"id":2})).1);
        }
        assert_eq!(hub.read(Session::question_deliveries).unwrap().len(), 1);
        assert!(!call(&mut ann, "task_wait", json!({"id":2,"wait_for_task":1})).1);
        assert!(!call(&mut ann, "drop", json!({"id":2,"reopen":true,"note":"Hand it over."})).1);
        assert_eq!(hub.read(|s| s.task_wait(2)).unwrap(), None);
    }

    #[test]
    fn task_waits_follow_a_rebased_patch_inside_a_later_merge() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let git = |args: &[&str]| super::super::git(root, args).unwrap();
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "fixture@example.invalid"]);
        git(&["config", "user.name", "Fixture"]);
        git(&["commit", "-qm", "base", "--allow-empty"]);
        git(&["switch", "-qc", "delivery"]);
        std::fs::write(root.join("feature"), "first change\n").unwrap();
        git(&["add", "feature"]);
        git(&["commit", "-qm", "first"]);
        let original = git(&["rev-parse", "HEAD"]);
        git(&["switch", "-q", "main"]);
        git(&["commit", "-qm", "independent change", "--allow-empty"]);
        let paths = Paths::new(root.to_owned(), root.join("socket"));
        let (hub, _server) = start(&paths).unwrap();
        hub.write(|s| {
            let mut title = String::new();
            s.add_task(1, "target", "ann", None, None).unwrap();
            s.claim(1, "ann", &mut title).unwrap();
            s.done_as(1, "ann", None, None, false, Some(&original), &mut title).unwrap();
            s.add_task(2, "follow-up", "bob", None, None).unwrap();
            s.claim(2, "bob", &mut title).unwrap();
            s.set_task_wait(2, TaskWait::Task(1)).unwrap();
        });
        task_wait_merges(&hub, root, &|| false, true).unwrap();
        assert_eq!(hub.read(|s| s.task_wait(2)).unwrap(), Some(TaskWait::Task(1)));
        git(&["cherry-pick", &original]);
        assert_ne!(git(&["rev-parse", "HEAD"]), original);
        git(&["commit", "-qm", "later delivery", "--allow-empty"]);
        for _ in 0..2 {
            task_wait_merges(&hub, root, &|| false, true).unwrap();
        }
        assert_eq!(hub.read(|s| s.task_wait(2)).unwrap(), None);
        let wakes = hub.read(Session::question_deliveries).unwrap();
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].member, "bob");
        assert!(wakes[0].body.contains("Task 1 merged."));
    }
}
