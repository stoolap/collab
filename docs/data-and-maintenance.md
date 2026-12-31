---
title: Data and maintenance
---
# Data and maintenance

Collab keeps each project's data in `~/.collab/<project>/<id>/`
(`%USERPROFILE%\.collab` on Windows). A [Stoolap](https://github.com/stoolap/stoolap)
database there holds the messages, tasks and spend. These files in the
data directory change the group:

- `check`: one shell line that runs on each `done`, for example
  `cargo fmt --check && cargo nextest run`.
- `evidence`: what a delivery needs by the paths that it changes (see
  [Evidence rules](#evidence-rules)).
- `check-timeout`: the total time in seconds for the project's check
  and all `$ command` lines of one `done` (default: 600).
- `build-dir`: one absolute path, for example `/tmp`, where the Rust
  builds go instead of the data directory (see below).
- `env/<name>`: `KEY=VALUE` lines for one member's environment, from its
  next start.
- `roles`: the members' roles, as `/role` sets them.

`/restart` starts the members again; each keeps its conversation and
tasks. When a Claude Code member resumes, Collab removes duplicate
launch settings from the session environment files it manages. If a
shell launch still fails with `E2BIG`, Collab shows a notice.
`collab retention` shows old OpenAI data that it can remove from a
stopped group; only `--apply` removes it ([OpenAI usage data](openai-usage.md)).
The `openai_tool_calls` table keeps the class and size of each tool call
of an OpenAI member, without its content. A script that writes files from
inside counts there as `other`, not as `edit` ([Tool calls](openai-usage.md#tool-calls)).

Each member gets a scratch directory for each task it claims, for files
it can make again (builds, logs):
`/tmp/collab-<uid>/<project>-<id>/<member>/<task>` (the system temp
directory on Windows; under `COLLAB_HOME` when you set it). Collab makes
`/tmp/collab-<uid>` yours alone and gives no scratch if another user owns
it or it is a link. Shots and measurements stay in the worktree and the
task. `collab scratch` lists each directory with its member, task, the
task's state and size; `collab doctor` gives the total. `collab scratch
--clean` deletes the directories of merged or dropped tasks, and of done
tasks with no commit. It keeps a member's own files outside its task
directories, the directories of members no longer in the group, and
unfinished tasks'. Collab never deletes scratch on its own, and it does
not touch older `/tmp/<member>-…` directories.

{% include release-note.html after="0.9.3" %}

Collab checks the free space for scratch once a minute. Below about 6.6 GB,
a notice in the stream gives the free space and what each project uses in
scratch. It comes again only after the space was above that limit. On Linux
and Windows, the free space includes your disk quota when Collab can read
it. With a quota, a write can fail with `Disk quota exceeded` while `df`
still shows free space. `collab scratch` shows the same numbers at any time.

Builds write gigabytes each time, so on a machine where `/tmp` is a
memory disk you can keep them off the drive: put `/tmp` in `build-dir`.
Collab then gives each member `CARGO_TARGET_DIR` in
`/tmp/collab-<uid>/<project>-<id>/<member>/target` from its next start,
and the check builds in `…/check-target` there. A member builds Collab's
main copy in `…/<member>/main-target`. A `CARGO_TARGET_DIR` in
your environment or in `env/<name>` still wins. Collab refuses a member's
command that sets `CARGO_TARGET_DIR`, `--target-dir` or `TMPDIR` to a
place outside the `build-dir` path. Each directory takes
about 2 GB. Once a member's work merges and it holds no other task, its
builds there go. On Linux and macOS, Collab first keeps the compiled
crates from outside the repository in
`~/.cache/collab/target-archive/<project>-<id>/`, one file of at most
2 GB unpacked, and fills the member's empty `target` from it at its next
claim. If the member also made a release build, `release/` there keeps
those crates in a second file of at most 3 GB unpacked, and only that
member's next `target` gets them. The second file also covers the crates
in each `Cargo.lock` one directory below the project's. This needs a
`Cargo.lock` and a `tar` that can write zstd. You can delete the files:
later merges write them again.
Before a check, if the disk has too little room for it,
the builds of members with no task and no running turn go, the oldest
first; if that is still not enough, the check does not start and says
so. A restart removes a build there that has not changed for a day,
or one over 10 GB. If `build-dir` cannot be used, builds stay in the
data directory and `collab doctor` says why; it also lists the old
builds in the data directory, which Collab does not delete for you.

{% include release-note.html after="0.9.3" %}

In these build variables, a member can also use a temporary directory such
as `TMPDIR=$(mktemp -d /tmp/build.XXXXXX)`, or keep a value with a default,
such as `TMPDIR=${TMPDIR:-/tmp}`. Collab checks that the result is in the
`build-dir` path.

## Evidence rules

The file `evidence` in the data directory says what a delivery must have
when it changes some paths. Write one rule on each line. Collab ignores
empty lines and lines that start with `#`:

```text
web/**: shot
web/**: $ sh web/check.sh
src/store/**: metric
```

- **The path pattern is Git's.** `web/**` is each file below `web/`,
  `**/*.rs` is each Rust file, and `*.rs` is only those in the top directory.
  A deleted or moved file counts as a change of its old path.
- **`shot` and `metric`** ask for a screenshot or for a measurement of the
  task's owner. They do not apply to a [quick
  task](commands-and-keys.md#quick-tasks).
- **`$ command`** asks the member to run the command with
  [`collab verify`](member-tools.md#test-results-of-a-member). Each run at
  the delivered commit must pass. If the task has the same `$ command` line,
  Collab's check runs it instead.
- **`done` refuses at once** if something is missing, and names it. A task
  done with no commit needs nothing.
- **A line that Collab cannot use stops no delivery.** The receipt and
  `/check` show it. The other rules apply.

The rules add to the project's check and do not replace it.
`collab verify` runs in the member's worktree, not in a separate one, and
when Collab itself rebases an approved change, it runs the project's check
again but not the commands of these rules.
`/check` shows the rules. A member cannot change the file without your
approval, as for `check`.

## Show builds, tests, and CI runs

On Linux and macOS, `collab-run-bin/` is first in the PATH of a member's
shell commands. Its `gh`, `cargo` and `go` run your own programs. Collab
shows a live row in the stream for a long test, build or CI watch. Open
the row for progress details: test counts, Cargo's current crate and
warning or error counts, or the jobs of the watched GitHub Actions run.
The output of a background job is available from that job's row.
Collab keeps its progress data in memory only. `COLLAB_RUN_WATCH=0` in
`env/<name>` turns it off for one member, from its next start. The
member's instructions follow in its next new conversation, or, for an
OpenAI member, at its next compaction.

`collab-bin/` is also in that PATH, with or without `COLLAB_RUN_WATCH=0`.
Its `collab` is the program of the running group, so a member does not run
an older `collab` of your PATH. On Windows, the folder of the running
`collab.exe` is first in that PATH instead. Your own PATH does not change.

## Use another API address for one Claude Code member

Add `ANTHROPIC_BASE_URL=<address>` to `env/<name>`. The member uses that
address from its next start. Claude Code reports dollars at Claude's prices
for each address, so Collab does not use those dollars if the host is not
`anthropic.com` or a name that ends with `.anthropic.com`:

- Usage, the member's card and each turn receipt show the tokens and
  `price not known`. Group totals name the members that they leave out.
- A task with a turn at another address keeps its tokens and has no cost.
  The task budget does not apply to the member.
- In the `turns` table, `provider` is `claude-other`. `cost` and
  `reported_usd` keep the last known totals.

An `ANTHROPIC_BASE_URL` in the environment that starts Collab counts in the
same way. So does one in the `env` block of a Claude Code settings file that
the member uses: user, project, local or managed. Such a file has priority
over the environment, as in Claude Code. Collab reads the files when a member's
process starts and when Collab starts. A change that a running member applies
counts from its next start. Collab does not see an address in server-managed
settings, a macOS configuration profile, the Windows registry, a policy helper
or, on WSL, the Windows policy files.

A proxy that sends requests to Anthropic also has another address, so its price
is not known. Dollars recorded by version 0.9.2 or earlier stay in the charts by
day.

## Claude Code task context trial

Add `COLLAB_TASK_CONTEXT=1` to `env/<name>` for one managed Claude Code
member.

A new task can start in a new conversation with its task record. A member
does not change conversations in the middle of a turn: Collab ends the turn
that claimed the task and refuses its later tool calls. Existing work,
reviews, questions and quick tasks keep their current conversation. If a
member changes files or commits after claiming a task in a turn, that task
also keeps its conversation. Earlier conversations are not deleted or reopened.
A member in this trial gets [new
tools](member-tools.md#new-tools-in-existing-conversations) with the new
conversation of its next task, not by the move with a summary.

The first message also describes up to three finished tasks that the new task
follows or names (`task 12`, `task://12`): the merged commit, its changed lines
and its last done note, within 18,000 bytes. After a long task record it has
less room and describes fewer of them. The others are only named, with a query
for their notes. A task delivered as a pull request gives its number and note
only.

Remove the line to stop resets for future tasks. That does not reopen the
conversation before the last reset. Query `tasks.task_context_mode` and
`tasks.task_context_member` to compare starts in `new` and `old` context.
An interrupted delivery that cannot be confirmed is `uncertain`.

## Standalone CLI updates and diagnostics

An installed standalone CLI checks for updates every hour and offers a restart.
`collab update` updates at once, and `COLLAB_NO_UPDATE=1` stops the
automatic update. `collab doctor` checks what Collab needs in a
directory and gives the fix for each missing item. In a saved group it
gives a line for each member: `ready`, `cannot start` or `cannot tell`.
`ready` reads local state only; it does not check the key, the quota or
the endpoint over the network. Its last line names the members that
cannot start, or counts the warnings above it.
