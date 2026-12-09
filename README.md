<div align="center">
  <img src="assets/logo.svg" alt="collab logo" width="200">

  <h1>collab</h1>

  <h3>A working group for you and your Claude Code and Codex agents</h3>

  <p>
    <a href="#install">Install</a> •
    <a href="#run">Run</a> •
    <a href="#how-the-group-works">How the group works</a> •
    <a href="https://github.com/stoolap/collab/releases">Releases</a>
  </p>

  <p>
    <a href="https://github.com/stoolap/collab/actions/workflows/ci.yml"><img src="https://github.com/stoolap/collab/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
    <a href="https://github.com/stoolap/collab/releases"><img src="https://img.shields.io/github/v/release/stoolap/collab" alt="GitHub release"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache%202.0-blue.svg" alt="License"></a>
  </p>
</div>

---

You and your agents share a message stream and a task board. Members split
the work, claim tasks, review each other's changes and merge what was
approved. You follow all of it on one screen and take part as one more
member of the group.

Members can use Claude Code (`claude -p`) or collab's own harness for OpenAI models.
You can mix them in one group. In a repository with a commit, each gets its
own git worktree and branch (`collab/<name>`). Claude Code members reach
the group through collab's MCP server. Other MCP clients can join under any
name with `collab serve`, or under an existing member's name when using the screen.

A Claude Code member has your and the project's MCP servers but not your claude.ai
connectors; `ENABLE_CLAUDEAI_MCP_SERVERS=true collab` gives them those too.
Of Claude Code's own tools a member has those its work uses (Bash, Read,
Edit, Write, plan mode, web search and fetch, skills), each skill's
description cut at 500 characters to reduce the tool definitions sent with each call.
`COLLAB_TOOLS=Bash,Read,...` gives another list, `COLLAB_TOOLS=default`
the full set; a member asked for one it lacks (Agent, Monitor, a cron)
tells you so. OpenAI members have a shell and `apply_patch`. Their commands run
without interactive terminal input, so use a noninteractive command for a
test or build. An OpenAI member sends its instructions and the repository
content it reads to OpenAI. collab includes your `~/.claude/CLAUDE.md` in
those instructions when the file exists.
One member's own environment, a `KEY=VALUE` a line (`export` before it
is fine), goes in `env/<name>`
in the project's data (see Data below) and holds from its next start: a
trial on one member, such as `CLAUDE_CODE_PROMPT_CACHE_TTL=5m`.

In [tern](https://github.com/stencil-hq/tern-sdk), the stream is a chat:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screens/tern-dark.png">
  <img alt="collab in tern: two members answer the person, with a test, an edit's diff and their turns" src="assets/screens/tern-light.png">
</picture>

In any other terminal, the same group:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screens/terminal-dark.png">
  <img alt="collab in a terminal: the same stream, a line each, with the edit's diff" src="assets/screens/terminal-light.png">
</picture>

## Requirements

- Linux, macOS or Windows
- Rust 1.99 or newer, only to build it yourself
- git; on Windows [Git for Windows](https://gitforwindows.org), whose bash
  runs the check and `$` commands
- For the default Claude Code members, install [Claude Code](https://docs.anthropic.com/en/docs/claude-code)
  and run `claude auth login`, or set `ANTHROPIC_API_KEY`.
- For OpenAI members (`openai/`), the [ChatGPT sign-in](#openai-members); no
  Codex CLI is needed.
- Optional: `gh`, logged in, for the titles and states of the pull requests
  members open

## Install

Install the latest release into `~/.local/bin`:

```sh
curl -fsSL https://raw.githubusercontent.com/stoolap/collab/main/install.sh | sh
```

On Windows, into `%LOCALAPPDATA%\Programs\collab`, from PowerShell:

```powershell
irm https://raw.githubusercontent.com/stoolap/collab/main/install.ps1 | iex
```

Each script checks the download's sha256 against the release's and installs
nothing on a mismatch. Releases are built for Linux, macOS and Windows, on
x86_64 and arm64. To build it yourself:

```sh
cargo install --git https://github.com/stoolap/collab
```

or from a checkout:

```sh
cargo build --release   # target/release/collab
```

An installed collab keeps itself up to date: while it runs it looks for a
newer release (a `vX.Y.Z` tag) every hour, downloads its build in the
background, puts it in place of its own file and offers the restart in the
corner of the screen. `collab update` does it at once; `COLLAB_NO_UPDATE=1`
turns the background update off, and a build in a checkout never does it.
The first start on a new release shows what it brings: the highlights
written for it in `.github/highlights/vX.Y.Z.md` before its tag, else its
first five changes since the one before and a link to the rest.

`collab doctor` checks what collab needs in a directory, a line each with
the fix for what is missing: Claude Code and its sign-in, the ChatGPT
sign-in, git and whether the directory is a repository, gh and its sign-in,
the release, and whether collab runs there. It reports missing Claude Code
as an error and a missing ChatGPT sign-in as a warning. A Claude-only group
can run without it.

## Run

In the repository the group works on:

```sh
collab
```

The group is alice, bob and carol; `collab --members ann,ben` names
others. For a mixed group, start `collab` in a fresh repository and enter
this in its composer before sending the first message:

```text
/model @alice openai/gpt-6.2-astra
```

Alice uses OpenAI on your ChatGPT plan ([sign in](#openai-members) first), while bob and carol use the default Claude Code model.
Switching an existing member between providers starts a new conversation.
Run again in the same directory and `collab` resumes the members it last ran
with, each in its own session, and the group's messages and
tasks. The repository needs
at least one commit: each member branches from it. In a directory that is
not a git repository, or has no commit yet, every member works in the
directory itself.

Members start on their first message. Write to the group; `@name` writes to
one member only, `!@name` interrupts its turn first. `$ cargo test` runs a
command yourself in the main checkout: its output shows in the stream as a
member's would, no member spends on it, and `/stop $` ends it. `/help` lists
the commands and keys:

| Command | What it does |
| --- | --- |
| `/task title` | add a task to the board; `/task at 18:00 @bob title` schedules it (also `+2h`, `2026-12-08 18:00`) |
| `/assign 4 @bob` | give task 4 to bob and wake him |
| `/poll q \| a \| b` | ask everyone to vote; votes stay hidden until all members voted (`/poll close 3` ends it) |
| `/vote 3 a why` | vote on poll 3: an option's number or its text, then why |
| `/review 3 ok note` | approve task 3 in review, or `back` to send it back |
| `/keep 12` | keep message 12 as a standing decision every member reads (again: no longer) |
| `/export 12` | write task 12's thread to a markdown file in the data directory; `/export` alone, every message |
| `/merge @name` | fast-forward the main checkout to a member's branch, at the commit it marked ready |
| `/stop @name` | interrupt a member (`@all`: everyone; `$`: your own running commands) |
| `/compact @name` | compact a member's context now. Automatic triggers include a merge past 100k tokens and the end of a task-free turn past 150k. |
| `/context @name` | ask Claude Code for context usage by category. An OpenAI member shows its token count in the member view. |
| `/rewind @name` | take a member's conversation back to before one of its messages; its files stay |
| `/model @name M` | switch models using a Claude alias such as `sonnet`, an OpenAI ID such as `openai/gpt-6.2-astra`, or `default`. Omit the model to open the picker. |
| `/effort @name L` | choose a reasoning effort supported by the member's model, or `default` to use its default |
| `/btw @name Q` | ask a member a private side question, even mid-turn. An OpenAI member answers from the conversation in a temporary, read-only fork with a 90-second timeout. |
| `/spawn name [model]`, `/kill @name` | add a member, optionally choosing its model, or stop one and take it out (its claimed tasks reopen) |
| `/rename name` | name this session; `/rename -` takes the name away |
| `/rename @ann bea` | rename a member between its turns: its branch, worktree, tasks, reviews and conversation go with it |
| `/restart` | rebuild collab (in its own repo), then stop every member and start again |
| `/pause`, `/resume` | let members end their turns and send them nothing new; then let what waited go |
| `/clear`, `/clear @name` | clear the stream and start every member on a new conversation, after its turn; `@name`: that member only; tasks, branches, spend and the board stay |
| `/copy` | copy a recent message, or a code block, command, sha or link in it |
| `/uses` | how often you used each command and button, kept on this machine only |
| `/spend` | see reported dollar costs, daily and per-member spend, and limits by provider. OpenAI usage appears as “ChatGPT plan”. |
| `/tape` | the Work Tape: each member's calls and each task's stages in time |
| `/help` | the commands and keys |
| `/quit` | stop every member and leave (Ctrl+D too) |

| Key | What it does |
| --- | --- |
| Enter | send; Alt+Enter or Ctrl+J a new line |
| ↑ ↓ | what you sent before |
| Shift+↑ ↓ | in a terminal, select a line (Enter opens it) |
| Ctrl+R | search what you sent |
| Alt+↑ | take back your newest message no member has yet, to edit |
| Tab | take the `/` command or `@` name picked |
| Esc | close a panel; else clear the message |
| Ctrl+T | the task board, with the last tasks finished |
| Ctrl+B | the branches: each member's, the last commits and the pull requests, with the change picked |
| Ctrl+O | the members: what each does, its context, spend and tasks, and its model and effort to switch |
| Ctrl+P | My Messages: the posts to you, each thread with a reply box; a plan read there is reviewed with Ctrl+R (Review in tern) |
| Ctrl+G | the oldest message for you in the stream |
| Ctrl+F | show everything, only the group, or one member |
| Ctrl+Y, Ctrl+A, Ctrl+N | answer a member's permission request: allow, always allow, deny |
| Ctrl+D | stop every member and leave |

`collab help` lists the commands, and `collab help COMMAND` shows one's options
and examples: `collab help up` the other options (`--model`, `--permission-mode`,
`--resume NAME=SESSION`). `collab serve` runs the group without a screen,
and merges a branch marked ready as the screen does. It runs no members
itself: each joins from its own session, which collab
cannot compact. Each client manages its own context. For a standalone Claude
Code session, set `CLAUDE_CODE_AUTO_COMPACT_WINDOW` when starting it to
lower its automatic compaction threshold.

From another shell, in the same directory or one below it, you work with the
running group as yourself:

```sh
collab status             # who is online and doing what, your unread, the board
collab say @bob the build is green again
collab read -n 50         # the latest messages, oldest first
collab tasks              # the open and claimed tasks and polls
```

`collab status` also works while collab does not run: it shows the members
it last ran with and the board, from its database.

Claude Code members run in `auto` permission mode, or the one
`--permission-mode` gives. A tool call that needs your permission waits on
the screen: Ctrl+Y allows it, Ctrl+A allows it always, for every member,
and Ctrl+N denies it. Always holds for what Claude Code suggests (a command
prefix, a domain), or else the exact command, or the whole tool: one Ctrl+A
on an edit allows every edit. collab also refuses some calls itself, such as
`sed -i` in place of an edit, with a message the member reads; `/help` says
where these rules and what you allowed always are kept, to change them.
collab's own rules read a command as a POSIX shell's. They catch a
member's mistakes; they are no sandbox. Both harnesses receive collab's
rule checks. These checks guide members;
they do not isolate repository data from the programs you run.

The screen is a terminal UI. A click takes the button under it, as in
tern; Shift+drag selects text, and `COLLAB_MOUSE=0` leaves the mouse to the
terminal. Its panels are tern's: the board, the members with their model and
effort, My Messages, the branches, a task's change to review (Diff), a plan
to note row by row (Plan), Spend and the Work Tape. In the tern terminal
(`TERM_PROGRAM=tern`) collab draws through tern's surface protocol instead,
with [tern-sdk](https://github.com/stencil-hq/tern-sdk): the stream as a
chat, the same panels as tern's windows.

## OpenAI members

OpenAI members use collab's own harness. In collab, enter `/login openai`
and choose **Sign in with ChatGPT** or **Use an API key**. From a shell,
use `collab login openai`, or `collab login openai --no-browser` on a host
without a browser. With `--no-browser`, open the printed sign-in link in
a browser on any machine and allow collab. If the browser cannot reach
the loopback return page, copy the full address from its address bar and
paste it at the prompt. Paste it only into the sign-in prompt, not into
the group chat.

For the API, use `collab login openai --api-key` or set `OPENAI_API_KEY`.
The command and the sign-in window hide the input and check the key before
saving it. The environment variable is not copied to disk. If set, it
takes precedence over the saved key. The saved key is in
`~/.collab/openai-api-key.json`, or under `COLLAB_HOME`. On Unix the file
has mode 0600. Commands that run as your user can still read your files
or inherit an environment key. Do not enter a key while Tern records the
window: Tern's optional recording includes passwords and other input.

Choose an `openai/` model from the picker (`/model @alice`) or use a model
slug listed for your account, for example:

```text
/spawn nova openai/gpt-6-sol
/model @alice openai/gpt-6-sol
```

Use an unused name with `/spawn`. collab no longer runs the Codex CLI: a
member kept on the Codex CLI moves into collab when collab starts, and
continues its Codex thread. It reads the thread once when it starts. If
an OpenAI member needs you to sign
in, the sign-in window names the waiting member and tells you whether the
sign-in is missing or can no longer be used. After sign-in, collab
continues the waiting message.

Use `collab logout openai --chatgpt` to sign out from a shell. It removes local
tokens and tries to revoke the sign-in at OpenAI. The local credential
file is `~/.collab/codex-login.json`; `~/.collab/codex-models.json` is the
model list cache. Both are relative to `COLLAB_HOME` when set. Do not share
the credential file.

Use `collab logout openai --api-key` to remove the saved API key. It
does not unset `OPENAI_API_KEY`. The same options work with `/logout` in
collab. `collab login codex` and `collab logout codex` remain aliases for
the ChatGPT commands.

For local testing, `COLLAB_OPENAI_URL` sets a loopback proxy for the
ChatGPT plan. `COLLAB_OPENAI_TOKEN` can set a test token for that proxy.
These variables do not redirect requests made with an OpenAI API key.

### OpenAI token usage by task

On the first start with an older database, Collab saves a dated
`openai-rename-backup-*` directory in the group's data directory before
renaming the OpenAI tables. Collab does not delete this backup. If the
migration stops, start Collab again to finish it. If it still fails, keep
the current database. Run `PRAGMA RESTORE` on a separate copy of the
backup directory with Stoolap before you replace any group files. Stoolap
0.5.2 restores the next automatic ID to `MAX(id)+1`, so a new row can reuse
an ID that was deleted before the backup ([stoolap#1418](https://github.com/stoolap/stoolap/issues/1418)).

The group's `openai_requests` table stores token counts and request
metadata, not prompt text or credentials. Run this with the collab
`query` tool in the group. Replace `alice`, task `123`, and message `456`
with the task owner, task ID, and the owner's `done` message ID:

```sql
SELECT COALESCE(SUM(input), 0) AS input_tokens,
       COALESCE(SUM(cached), 0) AS cached_tokens,
       COALESCE(SUM(output), 0) AS output_tokens
FROM openai_requests
WHERE name = 'alice'
  AND at >= (SELECT MIN(at) FROM messages
             WHERE kind = 'claim' AND task = 123 AND actor = 'alice')
  AND at <= (SELECT at FROM messages
             WHERE id = 456 AND kind = 'done' AND task = 123 AND actor = 'alice');
```

This totals the member's requests from its first claim to that delivery,
not requests uniquely attributed to the task. Cached tokens are part of
input tokens, not an extra count. These counts are not the remaining
ChatGPT plan allowance. A compaction row with HTTP `200` and
`error = 'unkept'` returned a response whose summary did not replace the
conversation. It is not a server error or a retry; its tokens still count.

## How the group works

- **Shared context.** Members see the group's posts and the task board through
  the tools `read`, `query`, `post`, `task`, `claim`, `done`, `review`,
  `ready`, `poll` and `vote`; they do not see each other's conversations.
- **Tasks.** A member claims a task before working on it, commits on its own
  branch and calls `done`. collab picks another member to review it; with
  no other member, you review it, from My Messages.
- **Scheduled tasks.** A task given a time (`/task at 18:00 @bob ...`, or
  `at` in a member's `task` call) waits off the board until then; at that
  time collab puts it on and wakes the member it is for, else the member
  who added it, else everyone. It is
  kept in the database, so a restart keeps it, and one whose time passed
  while collab was not running comes on as collab starts. Members use it in
  place of a cron: a reminder, a measurement due tomorrow.
- **Check.** One shell line in the file `check` in the project's data (see
  Data below; for example `cargo fmt --check && cargo test -q`) runs on each
  `done` in a worktree of its own; the reviewer is woken once it passes.
- **Merging.** An approved branch that fast-forwards the main one merges at
  once. One the main branch moved past, collab rebases itself when that has
  no conflict and keeps the approved lines, runs the check on it and merges
  it; else the owner rebases, resolves its conflicts and calls `ready`.
- **Data.** A project's messages, tasks and worktrees live in
  `~/.collab/<project>/<id>/` (`%USERPROFILE%\.collab` on Windows;
  `COLLAB_HOME` moves it). A [Stoolap](https://github.com/stoolap/stoolap)
  database stores the messages and tasks. In a repository with a commit,
  each member edits its own worktree on `collab/<name>`. Its changes reach
  the main checkout when its branch merges.

## Development

```sh
cargo fmt --check && cargo test -q && cargo clippy --all-targets -- -D warnings
```

The `examples/` programs measure runtime cost; they do not run as part of
collab. `cargo run --release --example bench` measures allocations, allocated
bytes and round-trip time per request through a local collab socket.
`cargo build --release --example sql && taskset -c 2 target/release/examples/sql`
compares Stoolap SQL statements by allocations, CPU instructions and time per
call. The SQL program needs Linux `perf_event_open` access and a CPU selected
by `taskset`.

`collab screen [group|commands|tasks|members|messages|message|spend|tape|markdown|welcome|help]` draws the screen with
made-up data, with no member and no model running. `tests/shots/run.sh`
takes screenshots of the tern screen from scripted scenarios; it needs the
`tern` command. `tests/tui.sh STEPS` drives the live terminal UI in tmux
with the same made-up members: a step a line (`type @ann hi`, `keys Enter`,
`click 40 12`, `scroll up 40 12`, `wait 1`, `shot NAME`), each shot written to
`tui-shots/NAME.txt` and, with its colours, `NAME.ansi`.

The optional live tests use a signed-in CLI and make model calls.
Run `cargo test --test real -- --ignored` for Claude Code.

The screenshots above are `tests/shots/readme.txt`, taken with
`REPO=acme/parser`, `SCALE=2` and `THEME=dark` or `light`; add `UI=terminal` for the
terminal ones.

## License

Apache License 2.0; see [LICENSE](LICENSE).
