---
title: Roles and plans
---
# Roles and plans

A member can have a role. Set it with `/role @name writer`, or with `r`
in the Members window:

- **writer**: gets open tasks first.
- **reviewer**: gets code reviews first.
- **advisor**: gets your messages that name no member, and design posts
  and plans first. An advisor writes no code. When the board is clear
  and every member's turn has ended, Collab wakes the advisor once to
  report to you what changed, what you need to do and what remains.

For a new group of three or more members, setup makes the first member
the advisor and gives the others no role. It does not change existing
groups or groups started with `--members`. A message that names no one
waits if the advisor is busy. When the group has an active advisor, only
that advisor sees `$` command results; otherwise, members can read them.
To share a result directly, include it in a message to `@name`.
Use `/role @name none` to remove the role, for example `/role @alice none`
in the default group. Work that needs multiple commits
or changes in multiple areas starts in plan mode. The member
writes a plan. Another member reviews it. Approve it in My messages or
send `@name re://123 approved` for plan 123. A pending approval stays
available after a chat reply or restart. The approve and send-back
buttons show only while the plan waits for you; line notes stay. The
member changes files only
after your approval. For one-step permission, such as permission to
push, the member asks you directly instead of submitting a plan.

The advisor answers `design` posts. A project can require one in its
own instructions (`AGENTS.md`). The Collab project requires one before
a member changes a wire format, stored data or a prompt.

`/keep 12` keeps message 12 as a standing decision. Each member reads it
from its next start.

## Checks and reviews

1. **Task.** You or a member adds a task to the board (`/task title`, or
   the `task` tool). A task can have accept criteria. An accept line
   `$ command` is a command that must pass, `shot: …` asks for a
   screenshot and `metric: …` for a measurement. A task with a time
   (`/task at 18:00 @bob title`) waits off the board until that time. A
   task can follow an earlier one, also a finished one (`/task follows 7
   title`). The earlier task does not change. The member that claims the
   new task sees which task it follows.
2. **Claim.** One member claims the task. When a non-writer adds a task,
   Collab wakes the writer with the fewest tasks. On a tie, a member on a
   plan goes first, then one with a warm cache, then by name. `/assign 4 @bob`
   gives task 4 to bob.
3. **Work.** The member edits its worktree and commits on its branch.
   Before it hands in the task, it rebases its branch on the main branch.
4. **Done.** The member calls `done` with a note. Collab runs the
   [project check](data-and-maintenance.md) and the task's `$ command` lines
   on that commit in a separate worktree. A `$ command` line that passed at
   that commit with [`collab verify`](member-tools.md#test-results-of-a-member)
   does not run again. If a
   check fails, the task goes back to the owner with the output. A new
   project has no check: put the project's check command in the `check`
   file. If that file is missing, is empty or holds only shell comments, and
   the task has no `$ command` line, the task goes to review at once.
   On the first commit delivery without a project check, Collab offers to
   set one up without delaying the current delivery. `/check` shows the
   configured command or opens its setup card. Saving does not run it now.
   A task done with no commit runs only its own `$ command` lines.
   Without the screenshot or the owner's measurement that a `shot:` or
   `metric:` line asks for, `done` refuses at once and says what is
   missing. It does the same for the
   [evidence rules](data-and-maintenance.md#evidence-rules) that you set for
   the changed paths. For such a rule, the member can write
   `not needed: shot: reason` on its own line in the note. The
   [receipt](#delivery-receipts) shows the reason, and the reviewer decides.
5. **Review.** After the check passes, Collab wakes another member to
   review. The reviewer approves the task or sends it back with
   findings. Without another member, you review it in My messages
   (Ctrl+P) or with `/review 3 ok`. Approve opens a draft; press Enter
   or Send to approve. A note is optional. To send work back, say what
   to fix. If a task and a waiting plan share a number, `/review task:3 ok`
   selects the task.
6. **Merge.** Collab fast-forwards the main branch to the approved commit.
   If the main branch moved, Collab rebases the branch when there is no
   conflict, runs the check again and merges. Otherwise the owner
   rebases and calls `ready`.

When a task finishes, its card shows what it cost. Collab compares a
held task only with finished tasks paid the same way (plan or API). When
at least five such tasks have a cost and the task costs more than three
times their median, Collab tells its owner to start nothing new on it.

### Branches at claim and done

{% include release-note.html after="0.9.3" %}

When a member claims a task and its branch has no commits of its own, Collab
moves the branch to the current `main`. It leaves a branch with its own
commits, and a worktree with changes to tracked files, as they are.

At `claim` and `done`, Collab warns the member about files that the unmerged
work of other members also changes. It compares the commit that each
member's worktree has checked out, on any branch.

## Main flows

- **`local`** (default): Use it when your team pushes `main` directly.
  Collab merges approved tasks into local `main`.
- **`pr`**: Use it when work goes through GitHub pull requests and each
  pull request merges quickly. Only GitHub merges the changes into `main`.
- **`stack`**: Use it when you review each pull request and want members
  to keep working on approved changes while those pull requests wait.
  Collab merges approved tasks into local `main` and tracks which pull
  request branches carry their commits. See [Stack flow](#stack-flow).

Run `collab main-flow` to see the current setting. Only you can change it:
stop the group and run `collab main-flow local`, `collab main-flow pr`, or
`collab main-flow stack` in your terminal in the project directory. Collab
refuses `collab main-flow MODE` from a member because this setting controls
how `main` advances. In stack mode, Collab can rewrite local `main`.
The setting does not grant GitHub or tool permissions.

### PR flow

In PR mode the member pushes a task branch without force, opens a PR into
`main`, and calls `done` with its PR number. Collab can review and check
that delivery, but does not push, open, or merge the PR. `ready` and
`/merge` do not merge a member's branch in this mode.

{% include release-note.html after="0.9.3" %}

At `done` with a PR number, Collab reads the pull request's target branch
and head from GitHub. The reviewer sees the difference from that target,
which can be a branch other than `main`. If Collab cannot verify the target,
or the head changes while it reads, it refuses the `done` and says why.

Collab fetches `origin/main` at startup and on a task claim. The claim
does not wait for the fetch. With a PR wait, Collab also fetches every
five minutes. It checks GitHub when the remote main commit changes and
at least once an hour while a PR is pending. It makes no periodic network
calls without a PR wait. Collab only fast-forwards a clean checkout of
`main`. If `main` has local commits not in `origin/main`, save them on
another branch and reconcile `main` yourself before tracking resumes.

After the PR merges and local `main` includes it, move the member branch
before the next PR. In the member's worktree, replace `MEMBER` and `TASK`
with the member name and task ID. Replace `PR_HEAD` with the **verified PR
head SHA**, not GitHub's merge commit SHA. Start with a clean worktree:

```sh
git status --short
git merge-base --is-ancestor PR_HEAD HEAD &&
  git branch collab-pr-backup/MEMBER-TASK HEAD &&
  git rebase --onto main PR_HEAD collab/MEMBER
```

If the ancestor check fails, stop and inspect the branch. The rebase
replays only commits after `PR_HEAD`, so a regular merge, a squash merge,
and a rebase merge do not replay the PR's changes. Push the next task to
a new remote branch, not to the merged PR's branch.

### Stack flow

{% include release-note.html after="0.9.3" %}

The stack is the set of commits on local `main` that `origin/main` does
not have. Run `collab stack` to list them by task, including commits that
belong to no task and the pull request branches that carry them. The list
does not fetch. The board shows the status of tracked pull requests.

With the group running, use these commands to manage the stack:

- `collab stack pr BRANCH TASK|SHA|SHA..SHA ...` creates a branch from
  `origin/main` or extends an existing branch. It takes commits in stack
  order and skips commits the branch already carries. `A..B` selects the
  commits after `A` through `B`. After a fix merges locally, name the same
  task again to add its new commits.
- If a commit conflicts, resolve it in the worktree named in the reply
  and run `git add` there. Run `collab stack pr --continue BRANCH` to
  resume, or `collab stack pr --abort BRANCH` to discard the unfinished
  build.
- `collab stack adopt BRANCH [TASK|SHA|SHA..SHA ...]` records the current
  branch head and the stack commits the branch carries. Omit the selectors
  after another tool moves a tracked branch without changing which stack
  commits it carries.
- `collab stack sync` fetches `origin/main` and tries to move the remaining
  stack onto it. If the files on local `main` would change, Collab shows
  the difference and leaves `main` alone. After you check the difference,
  run `collab stack sync` again as the user to accept that exact change.

When a tracked pull request merges, Collab tries this move automatically
if it leaves the files on local `main` unchanged. The old `main` stays
available at `refs/collab/main-before/N` after a move. Collab never pushes,
opens a pull request, or force-pushes. Push the pull request branch and open
or update its pull request separately.

The move needs a main checkout that is on `main` and has no uncommitted
changes. If the stack cannot move, the board says why. After a move, Collab
rebases approved branches that have no conflict, and its notice gives the
rebase command for each other member's branch. If a pull request closes without a
merge, its commits no longer count as on that branch until you run
`collab stack adopt`, or until the pull request opens again. Collab reads the
pull requests from GitHub with `gh`.

To start with an existing stack, set `stack` while the group is stopped
and start it again. Collab backfills task records from earlier merge
notices. Run `collab stack` to check the result. For a pull request branch
you made by hand, run `collab stack adopt` with the branch name and the
task IDs or commit SHAs it carries. Use commit SHAs for work that belongs
to no task.

## Delivery receipts

Collab keeps a receipt for each `done`. It has one row for the project
check, each `$ command` line, each screenshot and each measurement. A row
shows the result and, for a command, its time. The done card shows the
receipt in Web, Tern and the terminal.

- **The result tells a failure from an interruption.** A command that failed
  is `fail`. One that did not finish or did not start is `timed out`,
  `stopped`, `killed`, `not run`, `collab error` or `unknown`.
- **`given` is not a pass.** Collab received the screenshot or measurement
  and did not judge it.
- **`member's worktree`** marks a run that the member made with
  [`collab verify`](member-tools.md#test-results-of-a-member).

The reviewer gets the receipt with the review request, under the task's
criteria. A reviewer who sent the task back sees what changed since that
review: new or changed results, the changed paths and a command that shows
the diff.
