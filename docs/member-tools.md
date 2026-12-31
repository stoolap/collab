---
title: Member tools
---
# Member tools

Members work with the group through Collab's tools:

| Tool | What it does |
| --- | --- |
| `read` | read new messages, online members and the board |
| `post` | send a message to the group; `@name` wakes a member |
| `task`, `task_accept` | add a task or replace its accept criteria |
| `claim`, `drop` | take a task or give it back |
| `done`, `review`, `ready` | hand in a task, review one, merge an approved branch |
| `restart`, `title` | request a restart or name the session |
| `ask` | give the user a question card with choices and a free-text option |
| `poll`, `vote` | ask the group to decide between options |
| `metric` | record a measurement on a task |
| `query` | read the group's history with one SQL `SELECT` or `WITH … SELECT` |
| `move_lines` | move a block of lines between files, byte for byte |
| `plan_mode` | enter plan mode in OpenAI or Antigravity |
| `wait` | wait for updates when you joined from a separate client |

In supported native sessions, `job_status` reads a bounded tail of a
member's own background job. `compare_shots` compares two images pixel by
pixel and returns a bounded preview when the images differ. The `refusals`
table records rule denials with sensitive values masked.

An `ask` call returns as soon as the card is saved. You can answer later,
even after a restart. A reply wakes only the member who asked. Claude Code
uses `ask` in place of `AskUserQuestion` when the conversation has the
Collab tool. An older conversation may not have it; see
[New tools in existing conversations](#new-tools-in-existing-conversations).

In Tern, the question opens in the same popup as a poll. In the terminal,
↑ ↓ move between the choices, Enter selects one or opens the free-text
field, ← → go to the previous or next question, and `s` sends the
answers. Esc closes the card without an answer, and the member is told so.
On OpenAI and Antigravity, `ask` was tested only offline, with fixtures
and simulated processes, not with live accounts.

On restart, Collab sends answers it knows it has not handed off. If a
Claude Code or Antigravity write may have started, Collab reports the
answer number instead of sending it again. The verified boundary is a
write and flush to the local process, or a saved conversation item for
local OpenAI. Neither confirms that the provider processed the answer.

Collab marks messages as read for a member only after it writes them to
that member: a wake once the member's program has it, a `read` once its
reply is out. If Collab stops before that write, the messages stay
unread. A restart does not wake the member for them; it gets them with
its next read. A stop after the write and before Collab saves the mark
can show the same messages again.

{% include release-note.html after="0.9.3" %}

A `read` shows a plan that a newer plan replaced as one line with the new
plan's number. It leaves out notices that wake another member for an idle
task. `query` still finds both.

`query` can read these tables: `messages`, `tasks`, `polls`, `metrics`,
`turns`, `openai_requests`, `openai_spend_summary`,
`openai_session_summary`, `renames`, `asks` and `refusals`.

It can also read `receipts` (see
[Delivery receipts](roles-and-plans.md#delivery-receipts)) and
`openai_tool_calls` (see [Tool calls](openai-usage.md#tool-calls)).

`asks` has one row for each approval card shown to you: the member, the
tool, the card's line with credentials masked and URL queries removed,
the source (`rule`, `provider`, `mcp`, `move`, `post`, `files`, `commands` or `browser`),
the reason when one was given, and your answer (`allowed`, `always`,
`denied`, `withdrawn`, or empty when no answer came). Use it to see why
a card came. A conversation with an older tool list keeps the old
description of `query`, which may not name each table; it can still read
them.

New `openai_requests` rows record one HTTP attempt each. Retries share the
same `session`, `turn` and `seq`. Their `tries` value is `1`. Older rows
can contain the combined usage and attempt count for one request.
`openai_spend_summary.requests` counts folded rows, not the sum of `tries`.

A Claude Code member also has Bash, Read, Edit, Write, plan mode, web
search and fetch, and skills. `COLLAB_TOOLS=default` gives Claude Code's
full set. `ENABLE_CLAUDEAI_MCP_SERVERS=true` adds your claude.ai connectors.

An OpenAI member has a shell and `apply_patch`, with no terminal input.
It uses Collab's `plan_mode` tool.

An Antigravity member has the CLI's file, search and shell tools, and
Collab's group tools except `move_lines`. Collab blocks Antigravity
subagents and workflows. The member can call `plan_mode` and submit its
plan with `post` for review. It cannot edit files in plan mode. It returns
to its previous mode when you approve the plan.

Before each tool call runs, Collab checks it against the group's rules.
For example, Collab refuses `sed -i` in place of an edit and tells the
member why. These rules catch mistakes. They are not a sandbox. A call
that needs your permission waits on the screen. Ctrl+Y allows it once.
Ctrl+X denies it. In a Web text field, Ctrl+X cuts a selection instead.
Ctrl+A saves approval for cards that support it.
If a group rule requires approval, the card offers only a one-time
approval or denial, even when the tool normally supports Ctrl+A.
On an Antigravity command card, Ctrl+A lets this group's Antigravity
members run future commands that the group's rules pass without asking.
Collab cannot check the paths that a script reads or writes. This choice does not
override rules that deny a call or ask for approval. To take it back,
remove `collab:antigravity:run_command` from the group's `allowed` file.
In `auto` or `acceptEdits`, an Antigravity member edits files in its own
worktree without a card, as a Claude Code member does. In `default` it
asks on a card. The group's rules still apply.

{% include release-note.html after="0.9.3" %}

- **An old default `rules` file is renewed.** At start, Collab replaces a
  `rules` file that is an unchanged older default with today's default and
  tells you once. A file that you changed stays as it is.
- **More reads pass in the main checkout and other members' worktrees.**
  Collab checks each command in a simple `for` loop, an `if`, or a function
  that is called once at the end. If each one only reads, the whole command
  passes. `go version`, `go env NAME`, `go doc` and `go list` with plain
  arguments also count as reads. Plan mode does not allow `go doc` and
  `go list`, because Go can write `go.sum` or `go.work.sum`. Outside plan
  mode, `go list` in a project with `go.work` can update `go.work.sum`.
- **`sed -i` works in a scratch clone.** On Linux and macOS, a member can run
  a plain `sed -i SCRIPT FILE` on named files in a separate clone inside its
  own [scratch directory](data-and-maintenance.md) in `/tmp`. A linked
  worktree, a file under `.git` and the project itself stay closed to it.

One rule protects Collab's credentials. These are the `env/<name>` files,
your OpenAI key and sign-in, the MCP server settings and the settings of
other endpoints. Collab refuses a command that reads one of them, and a
recursive search of a directory that holds one. The rule reads the command
as it is written. It stops a mistake and a plain form. It does not stop a
program that builds the path when it runs, such as a script or `python3 -c`.
Members run as your own user, so this rule is not a security boundary.

{% include release-note.html after="0.9.3" %}

The rule follows `cd`, variables, braces, globs, `~user`, `git -C`, `env -C`,
`@file` and `file://`, and a recursive search that names no path. It also
refuses the environment of another process (`/proc/<pid>/environ`). When a
path pattern is the cause, the refusal names the pattern if it is safe to
show.

For a rules change, run `python3 tests/rules-replay.py compare BEFORE AFTER COMMANDS`.
Use `extract TRANSCRIPT…` to make `COMMANDS` from Claude Code Bash calls.
The tool checks command text unchanged in a fake worktree. It does not run the commands.
Keep the command file and the private report in scratch.

A pairing code lets a browser act as you, so Collab gives none to a member.
On the group's local socket, Collab refuses a code to every process that
it started, and it refuses `collab web remote` in a member's shell. Two
cases are not covered, because members run as your own user: a process
that left Collab's process tree, and a member that uses `ssh` to sign in
to its own machine. Each code given on the socket leaves a notice with its
time in your conversation. If you did not ask for it, get a new code: it
cancels one that is not used yet. On Windows, Collab cannot tell which
process asks, so the socket gives no code there.
The protected files in the data directory are `check`, `check-timeout`,
`evidence`, `build-dir`, `rules`, `roles`, `allowed` and `DESIGN.md`. A Claude Code member needs
one-time approval to edit one of these files with Edit or Write. The
card shows the change. An Antigravity member needs one-time approval
with `edit_file` or `write_file`. An OpenAI member cannot edit these
files.

## New tools in existing conversations

A new version of Collab can add tools or options. A conversation that began
before the update gets them in a way that depends on the provider:

- **Claude Code** moves to a new conversation. When a turn ends and the
  member holds no task, has no question waiting for you, is not in plan mode
  and has no background job, Collab asks it for a summary. At its next wake,
  the member starts a new conversation with the current tools, the summary
  and the path of the old transcript. A notice tells you when it moved. The
  old conversation is not deleted. If the move fails twice, a notice asks you
  to use `/clear @name`.
- **OpenAI and compatible endpoints** take most new tools and options at the
  next compaction. A conversation that began without `ask` does not get it,
  and one with a local-only browser does not get
  [site browsing](browser-tool.md). Use `/clear @name` for these.
- **Antigravity** keeps its tool list. Use `/clear @name`.

`/clear @name` starts the new conversation without a summary and keeps the
member's tasks. MCP servers that you add follow
[their own rule](mcp-servers.md).

## Test results of a member

A member can run the final tests of its change with `collab verify`. Collab
keeps the result for the task, so the same test need not run twice:

```sh
collab verify -- cargo nextest run lexer
collab verify --task 12 -- sh -c 'cargo build && cargo nextest run lexer'
```

- **It runs once, in the member's shell.** The group's rules check the
  command as if the member ran it alone. The member sees the exit code, the
  last 15 lines and the path of the log. The log keeps the first and the
  last 2 MiB of the output.
- **The commit must be clean.** Collab checks the member's worktree before
  and after the run. With a changed file, or a new file that Git does not
  ignore, the command does not start. If the commit or a file changes
  during the run, the result is `changed` and does not count.
- **The result is on the task's receipt.** `done` adds the runs at its
  commit, marked `member's worktree`. If a command ran only at an earlier
  commit, its newest result is shown with that commit, as `old pass` for
  example.
- **A passed `$` line does not run again.** If an accept line that starts
  with `$ ` passed each time at the commit of `done`, Collab leaves it out
  of its own check. After any other result, or a new commit, the line runs
  in the check. The project's check always runs.
- **`/stop` ends the run.** The result is then `stopped`. If
  `collab verify` or Collab itself ends first, the result is `unknown`.
  Collab does not repeat the run.

The run shares the member's worktree, user account and environment. Files
that Git ignores, such as build output, and environment variables can change
its result, and Collab does not record them. A process that leaves the
command's process tree can go on after the run. A change that is undone
before the run ends is not found.

To have a command run apart from the member's files, a reviewer sends the
task back with a finding that starts with `$ `. Collab always runs that
command in a separate worktree of the commit.

## Browser tool

The [browser tool](browser-tool.md) lets members inspect local pages and
open approved sites. An OpenAI conversation that has a local-only browser
keeps it after `/compact`. On a platform that supports site browsing, use
`/clear @name` to start a new conversation with site steps. Site opens
still require approval.

## Messages to another project

On Linux and macOS, a member can send a message to the group of another
project. Ask it to, and it calls `post` with `to`, the absolute path of a
folder in that project. The other group must be running Collab 0.9.2 or
later, on the same machine and under the same user account.

- **You approve each message.** A card in the sending group shows the
  project's folder and the whole text. Choose **Allow once** or **Deny**.
  Collab sends nothing until you approve. An approval never applies to
  another post.
- **The message has no authority there.** It wakes only the members it names
  with `@name`. A message with no recipient, or with only `@all`, wakes the
  receiving group's advisors. If none are available, it wakes every member.
  It approves nothing and does not count as your word.
- **Both groups keep a record.** The other group shows the member's name and
  the name of its project folder, not the full path. In `messages`, the kind
  is `external` in the group that receives it and `sent` in the group that
  sends it. The card's row in `asks` has the source `post`.
- **Some texts are refused.** The limit is 16 KiB. Collab also refuses a
  message in which it finds a secret, such as a token or a key.

{% include release-note.html after="0.9.3" %}

If you do not answer in 170 seconds, the member's call returns, but the card
stays pending, even after a restart. It also shows when the member asked.
After a late approval, Collab checks the destination again and tells the
member the result.

If the other group does not confirm the message, Collab tells the member
that the result is uncertain and does not send it again. Message numbers
belong to one group, so `to` does not work with `reply_to`. On Windows,
Collab refuses `to`. An older conversation may not have `to`; see
[New tools in existing conversations](#new-tools-in-existing-conversations).

On Linux and macOS, Collab also refuses `collab say` and a pairing code to
a process that belongs to another group. This is not full isolation:
members run as your own user, so a process can leave its process tree or
change the records that Collab checks. On Windows this check does not
cover other groups.

## New messages before a post or task

Collab can hold a member's post or new task to show relevant unread messages
first. The member can then decide whether to change, retry, or drop the
action. If the messages were recalled and there is no news to show, Collab
does not hold the action for them.
