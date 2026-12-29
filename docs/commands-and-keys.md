---
title: Commands and keys
---
# Commands and keys

`/help` shows the command list and key reference in Collab.
Use `!@name` to interrupt one member before writing to it.

For an Antigravity member, `/context` shows the reported context total,
not a breakdown by category. Antigravity does not support
`/rewind` or `/btw`, and Collab does not list its background jobs.
Collab can compact an Antigravity member at the same thresholds as
other members if its session advertises `/compact`. `/compact @name`
also works between turns with that support. The threshold for `agy`'s
own compaction is unknown. Split long work into smaller tasks or
compact between turns to limit context growth.

| Command | What it does |
| --- | --- |
| `/task title` | add a task; `/task at 18:00 @bob title` schedules it, and `/task follows 7 title` links it to task 7, open or closed. A title cannot start with `follows` and a number |
| `/quick request` | send a small, clear request to a writer for a short review; see [Quick tasks](#quick-tasks) |
| `/assign 4 @bob` | give task 4 to bob and wake him |
| `/task-edit 4 [title]` | change the title or acceptance criteria |
| `/task-drop 4 reason`, `/task-reopen 4 handoff` | drop a task or return it to the open list |
| `/task-wait 4` | release the wait on task 4; add `7` to wait for task 7, or `reply 17` to wait for a reply to message #17 and keep task 4 held until release |
| `/review 3 ok [note]` | approve task 3 or a pending plan with that number; `back` needs a reason |
| `/poll q \| a \| b`, `/vote 3 a why` | open a poll; vote on poll 3 |
| `/keep 12` | keep message 12 as a standing decision |
| `/merge @name` | fast-forward the main checkout to a member's ready commit |
| `/stop @name` | interrupt a member; `@all` everyone; `$` your own commands |
| `/compact @name`, `/context @name` | compact a member's context; show context use |
| `/clear` | clear the stream and start fresh conversations; drop open, claimed and scheduled tasks |
| `/clear @name` | start one fresh conversation; keep all tasks |
| `/rewind @name` | take a conversation back to before an earlier message; keep the files |
| `/model @name M`, `/effort @name L`, `/role @name R` | set a member's model, effort or role |
| `/fast @name`, `/ultrafast @name` | turn a member's fast or ultrafast mode on or off |
| `/btw @name Q` | ask a member a private side question, also during its turn |
| `/spawn name`, `/kill @name` | add or remove a member |
| `/spawn name --resume` | list the Claude Code sessions you began in this folder; the one you pick goes on as the new member. An outside session receives the group brief on its first turn. With a session's id it needs no list |
| `/rename @ann bea` | rename a member |
| `/rename title`, `/rename -` | name the session or clear its title |
| `/login [platform]` | show provider sign-in options |
| `/logout openai` | show how to sign out of ChatGPT or remove the saved API key |
| `/browser-sites`, `/browser-sites revoke ORIGIN` | list or remove saved site approvals of the [browser tool](browser-tool.md) for this project |
| `/pause`, `/resume` | send members nothing new; then send what waited |
| `/restart` | rebuild Collab (in its own repository) and start the members again |
| `/usage`, `/tape` | open Usage (`/spend` and `/cost` also work); open the Work Tape of calls and task stages |
| `/export 12`, `/export` | write task 12's thread or all messages to Markdown |
| `/copy`, `/uses` | copy from a message or show command use |
| `/recap` | write one line on the current work, its progress and the next step |
| `/help` | open this command and key reference |
| `/status` | open Members to see each member's state, model and context |
| `/quit` | stop all members and leave, without asking |

| Key | What it does |
| --- | --- |
| Enter | send; Alt+Enter or Ctrl+J adds a new line |
| Ctrl+Z, Ctrl+Shift+Z | undo or redo in the draft (⌘Z, ⇧⌘Z on a Mac); in Tern and the terminal front end, Alt+Z also does redo |
| ↑ ↓, Ctrl+R | go through or search what you sent |
| Alt+↑ | take back your newest message that no member has, to edit it |
| Tab | complete a command or name; with an empty main draft, take the newest suggestion |
| Esc | close a panel, clear a visible Tern address chip, or clear the draft |
| Ctrl+T, Ctrl+O | open the task board or Members |
| Ctrl+B | open Branches in the terminal front end |
| Ctrl+P | open or close My messages |
| Ctrl+G | jump to the oldest mention; in a nonempty Tern draft, open the draft editor |
| Ctrl+F | show all, only the group, or one member |
| Ctrl+Y, Ctrl+A, Ctrl+X | allow once, always allow when supported, or deny a permission request |
| Ctrl+D | with an empty draft, ask to close; Ctrl+D again closes and Esc goes back |
| Ctrl+C | while Collab closes, leave without waiting for the members |

## Quick tasks

Use `/quick` for a small, clear change. Collab assigns it to an eligible
writer or waits for one to become free. If no session can take quick tasks,
the request becomes an ordinary task. An advisor whose `task` tool supports
`quick` can also assign the request without posting an answer.

The reviewer gets the request and the whole diff. Collab uses ordinary
review if the diff changes more than 40 lines (additions plus deletions) or
four files, touches `.github/workflows/`, contains a binary file, or cannot
be shown in full as text. If the writer gives the task back, the advisor
gets the original request, or the task returns to the board if there is no
advisor. The repository's rules still apply.

## Run a personal command

Enter `$ cargo nextest run` to run the check in the main checkout. The command
gets no standard input. Use `/stop $` to stop it, or run an interactive
command in your terminal. On Linux and macOS, Collab asks you when `sudo`,
`ssh` or `git` in the command needs a password; in a script, write
`sudo -A`. Members' commands cannot ask.

In the terminal and Web, typing `$` in an empty message box adds a space
and starts shell mode. Press Backspace to remove that space and return to
plain text. Pasted commands must start with `$ `, including the space.
In Tern, type the space yourself; `$` alone is plain text.

When only you can run a command, members in new managed conversations give
it as a single `$ ` line in a code block that you can paste into Collab.

The advisor reads the command, how it ended and up to 4 KiB of its output
with its next message; with no advisor running, every member does. The
result wakes no one. It stays in the group's history, where any member can
look it up. The password you type for a command is not part of it, but
what the command prints is: do not print a secret with `$`.

### Command results in Web

The latest personal command result appears inside the composer. Scroll the
output to read more. Use **Stop** to stop a running command or **Close** to
hide the result.
