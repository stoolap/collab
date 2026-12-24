<div align="center">
  <img src="assets/logo.svg" alt="collab logo" width="200">

  <h1>collab</h1>

  <h3>A working group for you and your Claude Code, OpenAI and Antigravity agents</h3>

  <p>
    <a href="#install">Install</a> •
    <a href="#first-run">First run</a> •
    <a href="#a-task-from-start-to-end">A task from start to end</a> •
    <a href="#providers-and-sign-in">Providers</a> •
    <a href="#commands-and-keys">Commands</a> •
    <a href="https://github.com/stoolap/collab/releases">Releases</a>
  </p>

  <p>
    <a href="https://github.com/stoolap/collab/actions/workflows/ci.yml"><img src="https://github.com/stoolap/collab/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
    <a href="https://github.com/stoolap/collab/releases"><img src="https://img.shields.io/github/v/release/stoolap/collab" alt="GitHub release"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache%202.0-blue.svg" alt="License"></a>
  </p>
</div>

---

collab runs a group of AI agents on one repository. You are a member of
the group too. All members share one message stream and one task board.
Members split the work into tasks, write code on their own branches,
review each other's changes and merge the approved ones. You see all of
it on one screen.

collab is for developers who want several agents on one project, with
review and a record of each decision. One group can mix Claude Code,
OpenAI, Antigravity and models from OpenAI-compatible endpoints.

In the [Tern](https://github.com/stencil-hq/tern-sdk) terminal, the stream is a chat:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screens/tern-dark.png">
  <img alt="Tern shows a file-read group, a permission card and the My messages panel" src="assets/screens/tern-light.png">
</picture>

In other terminals, the same group shows one line for each event:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screens/terminal-dark.png">
  <img alt="The same work in the terminal" src="assets/screens/terminal-light.png">
</picture>

## Requirements

- Linux, macOS or Windows.
- git; on Windows, [Git for Windows](https://gitforwindows.org), whose bash runs the check.
- For Claude Code members: [Claude Code](https://docs.anthropic.com/en/docs/claude-code),
  signed in with `claude auth login`, or `ANTHROPIC_API_KEY` set.
- For OpenAI members: a ChatGPT sign-in or an OpenAI API key (see
  [Providers and sign-in](#providers-and-sign-in)).
- For Antigravity members: the [Antigravity CLI (`agy`)](https://antigravity.google/docs/getting-started/?tab=cli#download-and-install)
  on `PATH`, signed in with `agy login`.
- For Others members: a Chat Completions endpoint with streaming and
  tool support. No provider CLI is required.
- Optional: `gh`, signed in, for members' pull requests; Rust 1.99+ to build.

## Install

Install the latest release into `~/.local/bin`:

```sh
curl -fsSL https://raw.githubusercontent.com/stoolap/collab/main/install.sh | sh
```

On Windows, install into `%LOCALAPPDATA%\Programs\collab` from PowerShell:

```powershell
irm https://raw.githubusercontent.com/stoolap/collab/main/install.ps1 | iex
```

Each script compares the download's SHA-256 with the digest from GitHub
and installs nothing on a mismatch. Updates also check SHA-256. Neither
path verifies an independent release signature. When the install
directory is not on `PATH`, `install.sh` prints the line that adds it for
the current shell and the file that keeps it. To build from source, use
`cargo install --git https://github.com/stoolap/collab`.

An installed collab updates itself every hour and offers a restart.
`collab update` updates at once, and `COLLAB_NO_UPDATE=1` stops the
automatic update. `collab doctor` checks what collab needs in a
directory and gives the fix for each missing item. In a saved group it
gives a line for each member: `ready`, `cannot start` or `cannot tell`.
`ready` reads local state only; it does not check the key, the quota or
the endpoint over the network. Its last line names the members that
cannot start, or counts the warnings above it.

## First run

Start collab in the repository that the group works on:

```sh
collab
```

1. Choose Claude Code, OpenAI, Antigravity or **Others** (an
   OpenAI-compatible endpoint) in setup.
2. Follow the [provider's sign-in instructions](#providers-and-sign-in)
   if it needs credentials.
3. Setup makes the first member of the default group the advisor.
   Write your first message to start the advisor. Use `@name` to go
   directly to another member. For example: `@bob review the parser`.
   To remove the default role, use `/role @alice none`.

collab starts in any directory. In a git repository with at least one
commit, each member gets its own git worktree and its own branch,
`collab/<name>`. In a directory without git or without a commit, collab
asks first. Enter creates the repository if it is missing and an empty
first commit; your files stay out of it. S works in the shared
directory: members edit the same files and commit without review. collab
keeps that choice and does not ask again. Esc exits. When git cannot add
a member's worktree, that member works in the directory itself.

Starting in the same directory continues the same members. To skip
setup, use `collab --members ann,ben` to name the members or
`collab --model MODEL` to set the model for members without a saved
choice. Those members keep the model on restart. Run `collab help COMMAND`
for command options.

Use `!@name` to interrupt one member before writing to it. Enter
`$ cargo nextest run` to run the check in the main checkout. The command
gets no standard input. Use `/stop $` to stop it, or run an interactive
command in your terminal. On Linux and macOS, Collab asks you when `sudo`,
`ssh` or `git` in the command needs a password; in a script, write
`sudo -A`. Members' commands cannot ask.

In the terminal and Web, typing `$` in an empty message box adds a space
and starts shell mode. Press Backspace to remove that space and return to
plain text. Pasted commands must start with `$ `, including the space.
In Tern, type the space yourself; `$` alone is plain text.

When only you can run a command, members in new managed conversations give
it as a single `$ ` line in a code block that you can paste into collab.

The advisor reads the command, how it ended and up to 4 KiB of its output
with its next message; with no advisor running, every member does. The
result wakes no one. It stays in the group's history, where any member can
look it up. The password you type for a command is not part of it, but
what the command prints is: do not print a secret with `$`.

### Follow a turn

- The turn receipt shows elapsed time and, when known, tokens and cost.
  The [Usage section](#providers-and-sign-in) explains what the cost covers.
- After 20 seconds without progress, the member line shows what collab
  knows. An OpenAI retry can show the reason and a countdown. Other
  providers can show a general wait message. Work may still be running.
- Below the stream, collab shows up to three recent prompt suggestions,
  one line each. Tab takes the newest when the draft is empty. In Tern,
  click a suggestion to take it. Both take the complete first line even
  if the label is shorter. A member's suggestion disappears when you
  write to that member or it starts a new turn. In Tern, the × button on
  a suggestion removes it and leaves the draft as it is.

## A task from start to end

1. Tell the group what to fix, or add a task yourself with `/task title`.
2. A member claims the task and works on its own branch.
3. If a tool needs your permission, read its card before you allow or deny it.
4. Once the checks pass, another member reviews the change, or you review it in **My messages**.
5. Collab merges the approved change into the local main branch. It does not
   push automatically. You decide when to push.

### Checks and reviews

1. **Task.** You or a member adds a task to the board (`/task title`, or
   the `task` tool). A task can have accept criteria. An accept line
   `$ command` is a command that must pass, `shot: …` asks for a
   screenshot and `metric: …` for a measurement. A task with a time
   (`/task at 18:00 @bob title`) waits off the board until that time.
2. **Claim.** One member claims the task. When a non-writer adds a task,
   collab wakes the writer with the fewest tasks. On a tie, a member on a
   plan goes first, then one with a warm cache, then by name. `/assign 4 @bob`
   gives task 4 to bob.
3. **Work.** The member edits its worktree and commits on its branch.
   Before it hands in the task, it rebases its branch on the main branch.
4. **Done.** The member calls `done` with a note. collab runs the
   [project check](#data-and-maintenance) and the task's `$ command` lines
   on that commit in a separate worktree. If a
   check fails, the task goes back to the owner with the output. A new
   project has no check: put the project's check command in the `check`
   file. If that file is missing or empty and the task has no
   `$ command` line, the task goes to review at once.
   On the first commit delivery without a project check, collab offers to
   set one up without delaying the current delivery. `/check` shows the
   configured command or opens its setup card. Saving does not run it now.
   A task done with no commit runs only its own `$ command` lines.
   Without the screenshot or the owner's measurement that a `shot:` or
   `metric:` line asks for, `done` refuses at once and says what is
   missing.
5. **Review.** After the check passes, collab wakes another member to
   review. The reviewer approves the task or sends it back with
   findings. Without another member, you review it in My messages
   (Ctrl+P) or with `/review 3 ok`. Approve opens a draft; press Enter
   or Send to approve. A note is optional. To send work back, say what
   to fix. If a task and a waiting plan share a number, `/review task:3 ok`
   selects the task.
6. **Merge.** collab fast-forwards the main branch to the approved commit.
   If the main branch moved, collab rebases the branch when there is no
   conflict, runs the check again and merges. Otherwise the owner
   rebases and calls `ready`.

For a project that advances `main` through GitHub pull requests, stop the
group and run `collab main-flow pr` in the project. Run `collab main-flow`
to see the setting, or `collab main-flow local` to restore the default.
In PR mode the member pushes a task branch without force, opens a PR into
`main`, and calls `done` with its PR number. Collab can review and check
that delivery, but does not push, open, or merge the PR. `ready` and
`/merge` do not merge a member's branch in this mode. The setting does
not grant GitHub or tool permissions.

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

When a task finishes, its card shows what it cost. collab compares a
held task only with finished tasks paid the same way (plan or API). When
at least five such tasks have a cost and the task costs more than three
times their median, collab tells its owner to start nothing new on it.

## Commands and keys

`/help` shows the command list and key reference in collab.

For an Antigravity member, `/context` shows the reported context total,
not a breakdown by category. Antigravity does not support
`/rewind` or `/btw`, and collab does not list its background jobs.
collab can compact an Antigravity member at the same thresholds as
other members if its session advertises `/compact`. `/compact @name`
also works between turns with that support. The threshold for `agy`'s
own compaction is unknown. Split long work into smaller tasks or
compact between turns to limit context growth.

| Command | What it does |
| --- | --- |
| `/task title` | add a task; `/task at 18:00 @bob title` schedules it |
| `/assign 4 @bob` | give task 4 to bob and wake him |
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
| `/spawn name --resume` | list the Claude Code sessions you began in this folder; the one you pick goes on as the new member. With a session's id it needs no list |
| `/rename @ann bea` | rename a member |
| `/rename title`, `/rename -` | name the session or clear its title |
| `/login [platform]` | show provider sign-in options |
| `/logout openai` | show how to sign out of ChatGPT or remove the saved API key |
| `/pause`, `/resume` | send members nothing new; then send what waited |
| `/restart` | rebuild collab (in its own repository) and start the members again |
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
| Ctrl+C | while collab closes, leave without waiting for the members |

## Screens and shells

Type `/skill-name` to use a member's skill.

In Tern (`TERM_PROGRAM=tern`), collab uses Tern's own panels. In other
terminals, collab draws its own panels.

In collab's terminal front end, drag to select text. Release to send it to
the terminal clipboard (OSC 52). Press Ctrl+C to copy the selection again
and clear it. Press Esc to clear it without another action.

- In Tern's plain terminal, enable **Settings → Terminal → Security →
  Programs copy to the clipboard**. With **Ask**, Tern asks before copying.
  In iTerm2, enable **Settings → General → Selection → Applications in
  terminal may access clipboard**. In tmux,
  set `set -s set-clipboard on` when you want programs in the pane to copy.
- macOS Terminal does not support OSC 52. Set `COLLAB_MOUSE=0` to use its
  own selection and Copy command. In terminals that support Shift+drag,
  it still selects text in the terminal itself. `/copy` is still available
  for whole messages, commands and links.

- In Tern, **My messages** opens beside the stream. Click **messages**
  or press Ctrl+P. There, and in a narrow window, member messages use
  the available width; your messages stay in bubbles on the right.
- Click a message card in Tern's top-right corner to open the
  conversation directly. A notice inside the pane has an **Open** button.
  If a message comes while Tern hides the pane (another tab, or the window
  is covered or minimized), My messages opens on the newest one when the
  pane shows again. Neither returning to the pane nor clicking the
  top-right card opens a conversation over a draft, an open panel, or a
  permission card. When Tern brings collab over your tab, the window
  stays while you read a message. It goes back when you reply, close
  the conversation or leave the window.
- **My messages** keeps open questions at the top. A member's normal `read`
  lists its own open questions to you. Any reply you link to the question
  closes it, even if you say you will answer later.
- When a member reads several files in a row, Tern shows one `Read (N)`
  card. Open it to see each file and its line ranges. **Output** shows
  the individual calls.
- The Tern composer has no **Exit** button. Press Ctrl+D with an empty
  draft to confirm closing, or enter `/quit` to close without asking.

When a member's turn ends with news for you and the group then stays
idle for 240 seconds, collab writes one recap line at the end of the
stream (`※ recap: …`). It reminds you of the goal and where the work
stands, and gives one next step if known. It comes once until there is news again. The advisor's
model writes it (else the first member whose model can) from a short,
masked list of the group's records, in one request of a few hundred
tokens with no tools and no member's conversation; the request counts
in `/usage`. With no such member, or when the request fails, collab
writes the line from the records itself. `/stop` and your next message
stop a recap under way. Set
`COLLAB_RECAP=0` to turn it off, or `COLLAB_RECAP_IDLE` to a number of
seconds from 1 to 3600 to change the wait. `/recap` writes one at any
time, also when it is off. Only you see the line: no member reads it.

- Tern shows an address chip for a leading `@all`, or for a leading
  `@name` when that member is the only recipient.
  A draft such as `@ann @bob` shows a recipient summary instead.
  When the chip is visible, press Esc or click its close button to
  clear the address without clearing the rest of the draft.
- The Tern tray, Members and Tape put permission requests first, then
  failures that need attention, then working members. Idle, queued and
  exited members come after those. Equal priorities keep the group
  order. Tray cards can show a short reason for a failure.
- Tern's **usage** button opens Usage. Member notices stay
  visible between tool calls. Buttons with a supported shortcut show
  its key. Poll and effort colors follow the active theme. The task
  checklist above the composer shows only while an open, held,
  in-review or scheduled task is on the board; the Tasks panel keeps
  the finished ones.
- collab follows Tern's 12-hour clock setting when Tern reports it.
  Tern can pace the display of streaming replies when it supports that
  feature. collab does not redraw a hidden pane while Tern reports it
  hidden. If a user action arrives while Tern still reports the pane as
  hidden, collab draws again without waiting for a visibility update.
- Tern can reopen a saved group after Tern restarts. It does not reopen
  a group you exited, or one started with `COLLAB_HOME`, an OpenAI
  connection override, or overrides other than `--members`. This was
  verified on Linux, not macOS or Windows.

From another shell in the same directory, or in a subdirectory, you can
work with the running group:

```sh
collab status             # who is online, your unread messages, the board
collab say @bob the build is green again
collab read -n 50         # the latest messages, oldest first
collab tasks              # the open and claimed tasks and polls
collab lock build -- cargo build  # hold a named resource until the command ends
collab locks              # list current holders under COLLAB_HOME (Linux/macOS)
```

Use a harness background job if lock wait plus work can exceed its foreground timeout.
The lock ends when the executed command exits, even if it leaves children running.
Commands that close or reuse the inherited lock descriptor can release the lock early and are not supported.
For several steps under one lock, use `collab lock build -- sh -c 'cargo fmt --check && cargo nextest run'`.

`collab serve` runs the group without a screen and starts no members;
each MCP client joins with `collab mcp --as NAME`.

### Open a group in a browser

In Tern, type `/web` and enter the code shown in the local window. Tern
and the browser show the same group. One tab can connect at a time. A
connected tab normally reconnects without a code after a reload or
`/restart`. Close the tab without stopping the group. Double-click a member
in the top bar to show only that member; do it again to show the group.

Without Tern, stop the terminal session with `/quit`, then run
`collab web serve [DIR]`. The conversation continues there. Open the
address printed in the terminal and enter its code. Press Enter for a
new code or Ctrl+C to stop the group. The group runs even without a tab.

You can also install the group as a desktop web app. Use **Install** in
Chrome or Edge, or **File → Add to Dock** in Safari on macOS Sonoma or later. The
app still needs a running group at the same address. A group keeps its port
across starts. To choose it, add `--port N` to `collab web serve`, or to
`collab` in Tern, where `/web` opens the page: Collab listens on
127.0.0.1:N, or stops with an error if the port is in use. Later starts
keep N. In a terminal without Tern, use `collab web serve --port N`. A new app window may
ask for a pairing code. If both a tab and the app connect, the last window
to complete authentication stays connected.

The desktop app has one window with a tab for each open project and remote
group. **+** opens the start screen in its own tab. When you close the tab
of a project, the app asks whether to keep the project running. When you
close the window, it asks once for all running projects. A dot on a tab
shows that members work, or that the project waits for you. Drag a tab to
move it along the row. If the tabs do not fit, the button at the end of the
row opens a list of all projects. The arrow at the start of the row hides the
tabs, and the same arrow in the page shows them again. Address and SSH tabs
show the working dot, and can hide the row, only if the remote group runs
Collab 0.9.0 or later.

| Tab shortcut | macOS | Windows and Linux |
|---|---|---|
| new tab | ⌘N | Ctrl+N |
| tab 1 to 9 | ⌘1 … ⌘9 | Ctrl+1 … Ctrl+9 |
| next tab | ⇧⌘] | Ctrl+Tab |
| previous tab | ⇧⌘[ | Ctrl+Shift+Tab |
| close the tab | ⌘W | Ctrl+W |
| last project you used | ⇧⌘P | |

The app keeps these keys: in the desktop app, Ctrl+W does not delete a word
as it does in a terminal.

The desktop app connects to a group on a remote host by itself. The host
needs Collab 0.9.0 or later and a running group, for example from
`collab web serve DIR`. On the start screen, select **Connect over SSH…**
and type the host as for `ssh`: a name from your SSH settings,
`user@host` or `ssh://user@host:port`. Then select the group. It stays in
the list of the start screen. **Remove** deletes only that entry.

- The app starts the `ssh` of your system: `/usr/bin/ssh`, or on Windows
  `%SystemRoot%\System32\OpenSSH\ssh.exe`. Your keys and SSH settings apply.
- If `ssh` asks for a password, a key passphrase or a one-time code, the app
  shows the question and gives your answer to `ssh`. It never saves the
  answer, so `ssh` can ask again when you reconnect.
- For an unknown host, the app shows the fingerprint of its key. Compare it
  before you select **Trust and connect**. If the key of a known host
  changed, the app does not connect.
- You do not enter a pairing code. The app gives it to the page and never
  saves it. It saves the host, the folder, the local port and the time.
- If Collab on the host is too old, the app says so. Run `collab update`
  there and restart the group.
- `ssh` ends with the tab and with the app. The group keeps running. If
  the connection ends first, the tab offers **Reconnect**. Unsaved text in
  the file editor stays there, so you can copy it. The app notices a network
  that is cut after about a minute. You can reconnect before the host
  notices it too.
- If your SSH settings have a `LocalForward` for this host, the app's `ssh`
  holds that port too while the tab is open.
- The SSH server must allow the forward to a Unix socket. These settings
  refuse it: `AllowTcpForwarding no`, `AllowStreamLocalForwarding no`,
  `DisableForwarding yes`, a `PermitOpen` limit, and `restrict` or
  `no-port-forwarding` on your key.

Without the app, or for an older Collab on the host, forward the printed
port to **127.0.0.1 only** on your own computer. For example, if the port is
48123:

```sh
ssh -L 127.0.0.1:48123:127.0.0.1:48123 YOUR_SERVER
```

Then open `http://127.0.0.1:48123/`. If forwarding stops, close that tab,
restore the forward, and request a new code before reconnecting. Do not
expose the port on a public or shared interface. The handshake does not
protect against a program that takes over the forwarded port and relays
live traffic.

The desktop app also opens such an address in a tab. On the start screen,
select **Open Address…** and enter `http://127.0.0.1:48123` or the group's
HTTPS address. Then enter the code from the terminal of the group. The
address stays under **Saved addresses**. **Remove** deletes only that entry.
Closing the tab does not stop the group.

- For an address, the app does not start the SSH forward. Keep `ssh` running.
- Each opened tab needs a new code. The app saves the address, but not
  the code or the key.
- An HTTPS address that redirects to a sign-in page on another site does not
  open. Use a browser for it.
- To get system notifications from the group, turn on the bell of its page.
  The app shows them while the tab is not in front, with the address as
  their title. If none come, allow Collab in the notification settings of
  your system: the page cannot tell that they are off there.
- If a file in the tab has unsaved changes, the app asks before the tab
  closes and before it quits.

The paired browser has the full authority of the group, including the power
to read and write project files and to approve tools. The server listens only on loopback and checks the origin.
The code works once and expires in two minutes. It is not in the address,
the group stream, or SDK recordings. Collab does not pass the code or
browser key to member commands, their environment, or logs. The local
endpoint keeps unrelated websites, remote machines and other local users
out; it does **not** protect against a program running as you that
deliberately targets Collab or the browser.

Release binaries include the browser page on Linux, macOS, and Windows.
They do not need Node.js or read the page from disk. The release archives
include `web-licenses.txt` for the page's third-party licenses.

On Linux and macOS, a source build under its repository's `target/` builds
the page from committed sources, not the current checkout. It uses `main`
when its Rust inputs match the running binary. If `main` no longer matches
when the server opens, Collab looks for a matching package in recent `main`
history. If there is no match, rebuild Collab from committed sources.
It uses Node.js 22.12 or later in 22.x, 24.x, or 26 and later, plus npm
and Perl. While the browser server runs in Collab's own source repository,
Collab rebuilds the page when one of its merges changes `web/` or the logo
on `main` and the Rust inputs still match. The paired tab reloads without a
new code or a group restart. If the build fails or the Rust inputs change,
Collab keeps serving the last working page. Rust test source changes also
count as Rust input changes. After a pull outside Collab, run `/web` again
for a compatible update, or rebuild and restart for an incompatible one.

#### Use an HTTPS reverse proxy

Collab accepts only local browser requests by default. To allow one HTTPS
origin, start with `collab web serve [DIR] --allow-origin https://collab.example:8443`.
In Tern, start with `collab up [DIR] --allow-origin https://collab.example:8443`,
then use `/web`. Use the exact origin shown by the browser: a lowercase host,
no path, and no `:443` for the standard HTTPS port. The local address still works.

Keep Collab on loopback. Set up a dedicated TLS server in nginx and restrict
access to trusted users at the proxy. A paired tab can read and write project
files and approve tool calls. A pairing code expires in two minutes or after
five wrong attempts across connections. Do not rely on the code alone for
public access.

Put this block in the TLS `server` and replace `48123` with the local port
Collab prints. Do not proxy from a plain HTTP listener. Forward the original
`Host` and leave the browser's `Origin` header untouched, including for file
requests. The proxy may set a `Referrer-Policy`. Keep Collab's Content Security
Policy.

```nginx
location / {
    proxy_pass http://127.0.0.1:48123;
    proxy_set_header Host $http_host;
    proxy_http_version 1.1;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection "upgrade";
}
```

## Roles and plans

A member can have a role. Set it with `/role @name writer`, or with `r`
in the Members window:

- **writer**: gets open tasks first.
- **reviewer**: gets code reviews first.
- **advisor**: gets your messages that name no member, and design posts
  and plans first. An advisor writes no code. When the board is clear
  and every member's turn has ended, collab wakes the advisor once to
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
own instructions (`AGENTS.md`). The collab project requires one before
a member changes a wire format, stored data or a prompt.

`/keep 12` keeps message 12 as a standing decision. Each member reads it
from its next start.

## Providers and sign-in

Choose Claude Code, OpenAI, Antigravity or your own Chat Completions endpoint. collab does not recommend a
provider. One group can mix providers. Setup starts three members on the
provider you choose: the first is the advisor and the other two have no role.
Use `/role @name none` to remove the role.
For OpenAI and Antigravity, setup uses the catalog's
default model or the first listed model if there is no default. Later,
`/model @name MODEL` changes a member's model or provider.
`/spawn name MODEL` adds a member on that model.

**Claude Code.** collab starts Claude Code (`claude -p`) for each member.
Claude Code uses its own sign-in: a Claude subscription, a Console
account or `ANTHROPIC_API_KEY`. collab finds which one it uses and shows
it in Usage.

**OpenAI.** collab runs OpenAI members in its own harness. Enter
`/login openai` and choose **Sign in with ChatGPT** or
**Use an API key**. From a shell, use `collab login openai`
(`--no-browser` on a host without a browser). collab uses the first
eligible credential: a valid ChatGPT sign-in, then `OPENAI_API_KEY`,
then the saved key. If your ChatGPT sign-in ends, collab does not switch
to the paid API on its own. Sign in again, or sign out of ChatGPT
explicitly to let the next request use an API key if one is set or saved.

`/logout openai` only shows the two options. `/logout openai --chatgpt`
signs out of ChatGPT after you confirm it, even if the sign-in already
ended. If you stop sign-out before the server confirms it, collab keeps
the local sign-in record. `/logout openai --api-key` removes the saved
key. Neither command unsets `OPENAI_API_KEY`. The sign-in and the key
are in `~/.collab/codex-login.json` and `~/.collab/openai-api-key.json`.
Do not share these files.

When collab runs on another computer than your browser, the browser
cannot open the return page at the end of sign-in. This is expected.
Copy the address from the address bar and paste it into the sign-in
window. Or connect with `ssh -L 1455:127.0.0.1:1455 HOST` before you
open the sign-in link: the browser then comes back to collab, with no
paste. You can also sign in on your own computer and copy
`~/.collab/codex-login.json` to the same place on the host over SSH,
with mode 0600.

An OpenAI member sends its instructions, with your `~/.claude/CLAUDE.md`,
and the repository content that it reads to OpenAI. If the response
stream stops unexpectedly, collab can retry from the committed state
without repeating a completed tool call. It does not retry this way
after a provider-side tool starts in that response.

**Antigravity.** collab uses the unmodified Antigravity CLI through ACP
(`agy acp`). It does not read or copy your Google credentials. Sign in
with `agy login` outside collab. Google allows this ACP integration in
its [Antigravity terms (§6)](https://antigravity.google/terms/). collab
is not part of the [Google AI Ultra pilot for other apps](https://blog.google/innovation-and-ai/technology/developers-tools/google-ai-ultra-eligible-coding-agents/).
An Ultra account does not give collab a separate way to use Gemini
without `agy`.

An Antigravity member sends its instructions and the repository content
that it reads to Google. collab does not add `~/.claude/CLAUDE.md` to
those instructions.

Antigravity keeps its conversation records in `~/.gemini/antigravity-cli/`.
collab does not remove them. In its worktree root, the member can run
simple `ls` and `pwd` commands without asking if the group's rules allow
them. File reads that pass the group's rules also need no card. Other
shell commands, including Git commands, ask by default. If you deny a
tool request, the turn ends. The member gets the reason on its next turn.
collab checks that the hook runs at startup, not on each turn. The hook
directory is protected from ordinary writes, not from programs that run
as the same user and can change its permissions. If the hook fails,
Antigravity can allow some writes in its own worktree and temporary
directories without asking. The hook is not a sandbox. With a broken
hook, file edits and MCP calls have not been verified.
Live Antigravity model switching was not verified. See the
[verification notes](docs/verification.md) for the scope of the tests.

**Others.** Use `/login others` to add a Chat Completions endpoint. Collab
uses streaming and tool calls. Model quality depends on the model you
choose. The tool check sends one small request to your endpoint. Others
members do not support MCP tools or image input. In setup, select a saved
model explicitly, or use `/model @name others/<endpoint>/<model>` later.

Collab stores each endpoint in a separate file under `others/` in its home
directory. On Unix, Collab sets the file mode to 0600. On Windows, the file
inherits the directory’s access permissions. Keep Collab's home in a place
that only your account can read. An `http` address works only for this
computer; other addresses need `https`.

**Models.** `/model @alice openai/gpt-6.2-astra` moves alice to an OpenAI
model. `/model @alice sonnet` moves her to a Claude model. `/model @alice`
alone opens the list, including Antigravity models with the `google/`
prefix. A move between providers or between saved endpoints starts a new
conversation.
`/effort @name high` sets how hard a member thinks. With
`/effort @name auto` the member works at the effort of its task, which an
advisor or you set, and at the model's default when the task has none. `auto`
needs a model that keeps its prompt cache when the effort changes, or an
OpenAI model on the ChatGPT plan.
`/fast @name` runs a member on the same model at a higher speed and price,
and the same command turns it off. `/ultrafast @name` is faster and costs
more, for OpenAI members only. Both are off until you turn them on. Collab
refuses a mode that the member's model does not have, and it never changes
the model for one. On a Claude plan, fast turns use usage credits, not the
plan.

**Usage.** `/usage` separates USD reported by active providers from
recorded tokens for members without a dollar report. Reported USD is an
API-equivalent estimate, not a bill, and the USD total covers only the
members that report it. Historical dollar charts are also partial. Each
provider's section shows the current sign-in, with plan limits or separate
API usage details. Turn receipts do not estimate a dollar cost for
subscription or quota usage. An OpenAI receipt counts the turn's
requests, not its suggestion or `/btw` requests.
For a ChatGPT plan, Usage shows the plan's limits when an installed `codex`
program is signed in to the same ChatGPT account. Otherwise it shows a link
to the ChatGPT usage page. collab does not need `codex`.
For Antigravity, it shows how much of each weekly quota is used and when
it resets, if reported. The stream warns when a quota group goes above
80% and again when it runs out. Open an Antigravity member's row to see
its input, cached, and output tokens across recorded Antigravity turns.
The total excludes older turns with no provider and turns on another
provider. Usage does not estimate dollars for Antigravity. For Others
members, Usage shows tokens, not a cost. The context
chart shows members from all providers on one axis.
[docs/openai-usage.md](docs/openai-usage.md) explains the OpenAI request data.

The **Activity** calendar shows recorded member turns by local day.
It shows as many recent weeks as fit in the panel.

## Member tools

Members work with the group through collab's tools:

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

An `ask` call returns as soon as the card is saved. You can answer later,
even after a restart. A reply wakes only the member who asked. Existing
Claude Code and OpenAI conversations keep their tool lists. Use
`/clear @name` to start a new conversation with `ask`. A new Claude Code
conversation uses `ask` in place of Claude Code's `AskUserQuestion`.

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

collab marks messages as read for a member only after it writes them to
that member: a wake once the member's program has it, a `read` once its
reply is out. If collab stops before that write, the messages stay
unread. A restart does not wake the member for them; it gets them with
its next read. A stop after the write and before collab saves the mark
can show the same messages again.

`query` can read these tables: `messages`, `tasks`, `polls`, `metrics`,
`turns`, `openai_requests`, `openai_spend_summary`,
`openai_session_summary`, `renames` and `asks`.

`asks` has one row for each approval card shown to you: the member, the
tool, the card's line with credentials masked and URL queries removed,
the source (`rule`, `provider`, `mcp`, `move`, `files` or `commands`),
the reason when one was given, and your answer (`allowed`, `always`,
`denied`, `withdrawn`, or empty when no answer came). Use it to see why
a card came. A conversation that began before 0.6.1 keeps the old
description of `query`, which does not name `asks`; it can still read
the table.

New `openai_requests` rows record one HTTP attempt each. Retries share the
same `session`, `turn` and `seq`. Their `tries` value is `1`. Older rows
can contain the combined usage and attempt count for one request.
`openai_spend_summary.requests` counts folded rows, not the sum of `tries`.

A Claude Code member also has Bash, Read, Edit, Write, plan mode, web
search and fetch, and skills. `COLLAB_TOOLS=default` gives Claude Code's
full set. `ENABLE_CLAUDEAI_MCP_SERVERS=true` adds your claude.ai connectors.

An OpenAI member has a shell and `apply_patch`, with no terminal input.
It uses collab's `plan_mode` tool.

An Antigravity member has the CLI's file, search and shell tools, and
collab's group tools except `move_lines`. collab blocks Antigravity
subagents and workflows. The member can call `plan_mode` and submit its
plan with `post` for review. It cannot edit files in plan mode. It returns
to its previous mode when you approve the plan.

Before each tool call runs, collab checks it against the group's rules.
For example, collab refuses `sed -i` in place of an edit and tells the
member why. These rules catch mistakes. They are not a sandbox. A call
that needs your permission waits on the screen. Ctrl+Y allows it once.
Ctrl+X denies it. In a Web text field, Ctrl+X cuts a selection instead.
Ctrl+A saves approval for cards that support it.
If a group rule requires approval, the card offers only a one-time
approval or denial, even when the tool normally supports Ctrl+A.
On an Antigravity command card, Ctrl+A lets this group's Antigravity
members run future commands that the group's rules pass without asking.
collab cannot check the paths a script writes to. This choice does not
override rules that deny a call or ask for approval. To take it back,
remove `collab:antigravity:run_command` from the group's `allowed` file.
In `auto` or `acceptEdits`, an Antigravity member edits files in its own
worktree without a card, as a Claude Code member does. In `default` it
asks on a card. The group's rules still apply.
A pairing code lets a browser act as you, so collab gives none to a member.
On the group's local socket, collab refuses a code to every process that
it started, and it refuses `collab web remote` in a member's shell. Two
cases are not covered, because members run as your own user: a process
that left collab's process tree, and a member that uses `ssh` to sign in
to its own machine. Each code given on the socket leaves a notice with its
time in your conversation. If you did not ask for it, get a new code: it
cancels one that is not used yet. On Windows, collab cannot tell which
process asks, so the socket gives no code there.
The protected files in the data directory are `check`, `check-timeout`,
`build-dir`, `rules`, `roles`, `allowed` and `DESIGN.md`. A Claude Code member needs
one-time approval to edit one of these files with Edit or Write. The
card shows the change. An Antigravity member needs one-time approval
with `edit_file` or `write_file`. An OpenAI member cannot edit these
files.

### MCP servers

Add a server for all members from your terminal, outside collab:

```sh
collab mcp-server add docs https://docs.example.com/mcp
collab mcp-server add notes --env NOTES_TOKEN -- notes-mcp --stdio
collab mcp-server list
collab mcp-server disable docs
collab mcp-server enable docs
collab mcp-server revoke docs search
collab mcp-server remove docs
```

Run `disable` or `enable` from the project directory. The setting applies
only to that project and does not change saved approvals. `list` shows the
project setting, not the tools in a running session. New sessions use the
setting. Running OpenAI sessions use it after their next successful
compaction. For Claude Code and ACP, use `/clear @member` to start a new
session. This setting does not control MCP servers configured outside
Collab.

A server is a remote address or a local command. Both use MCP `2025-11-25`.
`add` lists the tools without sending your conversation or worktree
contents. Review the tool names and descriptions before you confirm. The
settings are personal; files in a repository cannot add servers. OAuth is
not supported.

For an address, `add` prompts for an optional bearer token without echoing
it. The transport is Streamable HTTP. Use HTTPS, or HTTP with a numeric
loopback address for local tests.

For a command after `--`, `add` resolves the program to an absolute path
and shows the path and each argument. The command runs on this machine
with your permissions and no sandbox. Your approval fixes the path, not
the contents of the file. collab starts no shell. On Windows, `add`
refuses a `.cmd` or `.bat` file. Name the program that the script runs.

Each local server has one working directory, `NAME.run`, in collab's
personal MCP directory. Discovery and all members use this directory,
not the repository. Its files stay between processes. On Unix, you
must own the directory and its mode must be 0700. `remove` deletes it
only when it is empty. Otherwise it reports where the files remain.
`add` refuses a name whose directory holds files.

The server gets a short list of variables from collab's environment
(on Unix: `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `TERM`, `LANG`,
`TMPDIR`) and each `--env` variable. collab asks for each `--env` value
at a hidden prompt and saves it like a token.

A command runs only at `add`, to list its tools, and for a call that you
approved. Each member gets its own process for each server, and the process
stays for the member's next calls. The process ends at `/clear @name`, when
the member is removed or renamed, and when collab closes. It also ends when
a call fails or stops in a way that leaves the server's state unknown.
After `remove`, the process ends at the next MCP step: a call or a new
conversation. A new process loses what the earlier one kept in memory; the
files in its directory stay. If the member called the server before,
the first result from the new process says so. A server that ignores
the end of its input can stay alive if collab stops suddenly; this was
seen on Linux and Windows. Local servers were measured on Linux,
macOS and Windows (ARM64) with test servers. A real Stoolap server
(`npx -y @stoolap/mcp`) was measured on Linux and macOS, not on Windows.
With npm's default settings it lists its tools but cannot open a
database, because npm does not run the install script of
`@stoolap/node` (stoolap-node#14). Add `allow-scripts=@stoolap/node` to
`~/.npmrc` before you add it.

New servers and newly approved tools appear only in a new conversation. To
start one for a member, type `/clear @name` in collab. `/restart` continues
the old conversation without them. Removing a server or losing approval
for a tool blocks later calls from existing conversations too.
If a remote server changes or adds tool definitions, collab tells the group
when a new conversation checks that server. Remove the server and add it back
to approve the new definitions. Removing it also clears its Always Allow
approvals.
`collab doctor` connects to remote servers to check tool definitions
without calling tools. It names each server and reports changed
definitions. If a changed tool had an Always Allow approval, doctor
removes that approval and names the tool. To review and approve them
again, remove the server and add it back. For a local server, `collab doctor` checks the saved
program without starting it.

An OpenAI member calls a tool as `mcp__<server>__<tool>`. Claude Code and
Antigravity members get the tools from collab's own MCP server, so Claude
Code shows `mcp__collab__<server>__<tool>`. The server address and
token stay in collab. collab sends each request and runs each command.
A member does not get a tool whose full name is longer than 64
characters. `collab doctor` names each such tool. Tool call lines and
approval cards show the server and tool name.

Calls ask for your approval by default, even in `auto`. The card shows the full
destination and the data to send. It controls whether collab sends the data,
not what the server does after it receives it. **Allow once** approves only
that call. **Always Allow** approves this tool on this server for all members
and conversations, with any arguments. The stream shows when Collab uses this
approval. Use `collab mcp-server list` to see saved approvals and
`collab mcp-server revoke NAME TOOL` to remove one without removing the server.
Revoking an approval does not recall a request already sent. If the tool
definition changes or you remove and re-add the server, the approval ends.
If Collab cannot save the removal of an approval, it warns you and stops using
that approval in the current process. Until removal succeeds, another Collab
process or a restart can still use it if the old, approved definition returns.
Run `collab mcp-server revoke NAME TOOL` before you restart or use another
Collab process. If another settings change holds the lock, try again when it ends.
An unknown result can bring back the card with a warning before another call.
On an Antigravity member, a card that you do not answer in 170 seconds
closes without sending the call. Plan mode, subagents and `/btw` do not
call these tools. If collab stops while a call runs, it does not send
the call again. The member reads the saved result or sees that the
result is unknown. The personal MCP integration does not accept servers
from repository files. It does not support server requests, resources
or prompts. The member rules are not an operating system sandbox.

Claude Code and Antigravity members also keep the MCP servers in their own
settings. Collab does not change those servers or show a card for them.
Collab checks repository launch files before it starts either kind of
member. This check does not apply to the servers added here or replace
approval for personal MCP tools.

### Repository trust

At startup, Collab asks whether to trust unreviewed launch files it finds
in the repository, existing member worktrees, or relevant directories
outside the repository. It checks Claude Code's `.mcp.json` and project
settings, and Antigravity's `.agents/mcp_config.json`, `.agents/hooks.json`,
and `.agents/plugins/`. It also checks Claude Code skills
(`.claude/skills/*/SKILL.md`), subagents (`.claude/agents/`) and commands
(`.claude/commands/`) whose front matter may set `hooks`; the screen lists
each one as "May run hooks". A repository that has such files asks for
trust once more after this check was added. More than 8 directory levels
or 256 entries under one of these directories, or a link out of the
repository, means Collab cannot offer trust. Skills nested deeper
(`apps/web/.claude/skills/`) load once Claude works on files beside them,
so Collab checks those too. It finds them with `git ls-files`, so it does
not check a skill in a directory Git ignores, in a Git submodule, or
reached through a link; `collab doctor` warns when the repository has
submodules. A skill added while members run is checked at their next
start. If the scan times out or fails, collab does not offer trust.
The screen counts the hooks, MCP servers and settings for each platform.
Details (D) lists each source with its full commands. Review the commands
and the scripts they call before you trust them. The list does not show
those scripts.

- **Start without project settings.** Claude Code skips project and local
  settings, including project MCP servers, `CLAUDE.md`, skills, commands,
  and subagents. Even project servers approved in Claude Code do not load
  in this mode. Your user-scope servers and Collab's own server still load.
  A Claude Code member keeps its session when trust changes. Project
  settings stop while the files are not trusted and load again after you
  trust them. Text that the member already read stays in its conversation.
  Antigravity members with untrusted launch files do not start. Collab has
  not verified a way to disable those files while starting Antigravity.
  Your own Antigravity profile servers still load when the member starts.
- **Trust repository.** Collab saves digests of the reviewed files in its
  local data directory. If a checked file changes, the next startup asks
  again. If the files or trust record cannot be read, Collab does not offer
  trust. `collab doctor` reports the trust status without printing the paths
  or commands from those files.

This check is not a sandbox. It does not pin scripts called by launch files
or prevent changes between Collab's check and the provider's read. A new
prompt after a change is a warning, not a guarantee about what will run.

Older collab releases did not check these launch files. The recorded
tests verified process startup, not permission to call an individual
MCP tool.

## Data and maintenance

collab keeps each project's data in `~/.collab/<project>/<id>/`
(`%USERPROFILE%\.collab` on Windows). A [Stoolap](https://github.com/stoolap/stoolap)
database there holds the messages, tasks and spend. These files in the
data directory change the group:

- `check`: one shell line that runs on each `done`, for example
  `cargo fmt --check && cargo nextest run`.
- `check-timeout`: the total time in seconds for the project's check
  and all `$ command` lines of one `done` (default: 600).
- `build-dir`: one absolute path, for example `/tmp`, where the Rust
  builds go instead of the data directory (see below).
- `env/<name>`: `KEY=VALUE` lines for one member's environment, from its
  next start.
- `roles`: the members' roles, as `/role` sets them.

`/restart` starts the members again; each keeps its conversation and
tasks. When a Claude Code member resumes, collab removes duplicate
launch settings from the session environment files it manages. If a
shell launch still fails with `E2BIG`, collab shows a notice.
`collab retention` shows old OpenAI data that it can remove from a
stopped group; only `--apply` removes it ([docs](docs/openai-usage.md)).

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

Builds write gigabytes each time, so on a machine where `/tmp` is a
memory disk you can keep them off the drive: put `/tmp` in `build-dir`.
Collab then gives each member `CARGO_TARGET_DIR` in
`/tmp/collab-<uid>/<project>-<id>/<member>/target` from its next start,
and the check builds in `…/check-target` there. A member builds collab's
main copy in `…/<member>/main-target`. A `CARGO_TARGET_DIR` in
your environment or in `env/<name>` still wins. Collab refuses a member's
command that sets `CARGO_TARGET_DIR`, `--target-dir` or `TMPDIR` to a
place outside the `build-dir` path. Each directory takes
about 2 GB. Once a member's work merges and it holds no other task, its
builds there go. On Linux and macOS, collab first keeps the compiled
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
builds in the data directory, which collab does not delete for you.

## Development

The tests run with [cargo-nextest](https://nexte.st)
(`cargo install cargo-nextest`).

```sh
cargo fmt --check && cargo nextest run && cargo clippy --all-targets -- -D warnings
```

- `collab screen [SCENE]` draws the screen with made-up data.
- `tests/tui.sh STEPS` drives the terminal UI in tmux.
- `cargo run --release --features examples --example bench` measures runtime cost.
- `cargo nextest run --test real --run-ignored only` makes live Claude
  Code calls. Run it only with approval from the account owner.

`tests/shots/run.sh` uses `tern` to take screenshots with a debug build.
Pass a scenario name such as `readme` or a path such as
`tests/shots/readme.txt`. Use `--help` for settings, including `COLLAB`
to select a prebuilt binary and `OUT` to change the output directory.

To reproduce the screenshots above:

```sh
PERSON=you REPO=example/parser SIZE=1200x820 SCALE=2 THEME=both tests/shots/run.sh readme-tern
PERSON=you REPO=acme/parser SCALE=2 THEME=both UI=terminal tests/shots/run.sh readme
```

To combine labeled PNGs for one review attachment, use FFmpeg with the
`drawtext` filter and `ffprobe`:

```sh
tests/shots/compare.sh /tmp/review.png /tmp/before.png /tmp/after.png
```

CI runs `cargo fmt`, nextest and clippy on Linux, macOS and Windows. It
starts on each push to `main` and on each pull request; it has no manual
start. A new push stops the older run of the same branch or pull request.

`tests/remote-check.sh mac|win SHA` runs `cargo fmt`, clippy and nextest
on one commit on a macOS or Windows machine over `ssh`. It copies the
commit with vendored crates into a temporary directory, limits the time
of each stage, brings the logs back and removes the directory. Its exit
status is 0 when all passed, 1 when a stage failed and 2 when the check
did not complete. It installs nothing and changes no settings there.

`tests/remote-package.sh mac|win COMMIT OUT_DIR` builds a trial desktop
package there and brings it back. It keeps one folder on the machine,
`~/collab-package-cache`, so that crates that did not change are not
compiled again. The folder has a size limit, and a new Rust version
empties it. Release and signed builds do not use it. Run
`sh tests/remote-package-test.sh` after a change to the script.

The release workflow builds each target, runs each binary that its
runner can run with `--version` and `tests/release-smoke.sh`, and makes a
draft only on a pushed `v*` tag. Start it by hand for a rehearsal:
the same builds and checks, with the archives kept as the run's
artifacts. `tests/remote-check.sh` does not run the Linux ARM64 binary;
the release workflow checks it on an ARM64 runner.

The workflow signs and notarizes both macOS binaries; Apple does not support stapling a ticket to a standalone executable.

### Sign an update

The maintainer creates a password-protected Minisign key outside the checkout
and CI. Keep the private file in `~/.minisign/minisign.key`, its password in a
password manager, and a copy of the encrypted file on a separate device. Keep
only the base64 line of the public key in `release/update-keys`. A pushed tag
without a valid release public key stops before building.

To make the key once, install Minisign (on Debian or Ubuntu: `sudo apt install
minisign`) and run these commands in your own terminal. Do not use `-W`, which
would generate an unencrypted key.

```sh
umask 077
mkdir -p ~/.minisign
minisign -G -p ~/.minisign/minisign.pub -s ~/.minisign/minisign.key
```

After the tag build makes its draft, run this from a trusted checkout in your
own terminal, with Minisign, Python 3.9 or newer and an authenticated `gh`:

```sh
python3 release/publish.py publish vX.Y.Z FULL_COMMIT_ID
```

The command checks the remote tag and main branch, downloads and hashes all six
archives, and signs `SHA256SUMS` with a comment that names this repository and
release. Enter the password only at Minisign's prompt. The command verifies and
uploads the signature, then asks whether to publish. If you stop after upload,
run the same command to continue. Do not change the draft in another terminal
while signing or publishing it.

Both `collab update` and the background updater verify the signature and the
platform archive before replacing the binary. They refuse releases older than
the running version. The previous release stays public while a draft is being
signed. The first-install scripts and clients through 0.7.1 do not verify the
update signature; they can still install the first signed release. To check the
first signed binary independently, get the public key from a trusted source
outside the release and verify its checksum list before installing. Signing
does not protect against compromised builds or changes to first-install scripts.

To change keys, ship a transition release that embeds both public keys and sign
it with the old key. Sign later releases with the new key. If a client misses
the transition, verify that release with its old trusted key before installing
it by hand. Keep the transition release available. If the old key is lost or
compromised, install a new release by hand after verifying it independently.

## Trademarks

Model provider names and logos are trademarks of their respective owners.
Collab shows them only to identify which provider's model a member runs.
Collab is not affiliated with, sponsored by, or endorsed by these companies.

## License

Apache License 2.0. See [LICENSE](LICENSE).

The web interface's layout is adapted from the open-source design of
[Tern](https://github.com/stencil-hq/tern-sdk); thank you to its authors.

The web page carries third-party code under its own licenses: the bundled npm
packages, and layout rules adapted from Tern (MIT, Copyright (c) 2026 Stencil
Labs, Inc.; see [web/src/tsp/TERN-LICENSE.txt](web/src/tsp/TERN-LICENSE.txt)).
Their notices are in `web-licenses.txt` in each release archive, built from the
installed packages by `web/tools/licenses.ts`.

The binary links Rust crates under their own licenses. Their notices, and the
Rust standard library's, are in `rust-licenses.txt` in each release archive,
built from the crates' own license files by `release/rust_licenses.py`.
