<div align="center">
  <img src="assets/logo.svg" alt="collab logo" width="200">

  <h1>collab</h1>

  <h3>A working group for you and your Claude Code, OpenAI and Antigravity agents</h3>

  <p>
    <a href="#install">Install</a> •
    <a href="#first-run">First run</a> •
    <a href="#a-task-from-start-to-end">A task from start to end</a> •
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
review and a record of each decision. One group can use Claude Code,
OpenAI and Antigravity members together.

In the [tern](https://github.com/stencil-hq/tern-sdk) terminal, the stream is a chat:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screens/tern-dark.png">
  <img alt="collab in tern: two members answer the person, with a test, an edit's diff and their turns" src="assets/screens/tern-light.png">
</picture>

In other terminals, the same group shows one line for each event:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screens/terminal-dark.png">
  <img alt="collab in a terminal: the same stream, a line each, with the edit's diff" src="assets/screens/terminal-light.png">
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

Each script checks the sha256 of the download and installs nothing on a
mismatch. To build from source, use
`cargo install --git https://github.com/stoolap/collab`.

An installed collab updates itself every hour and offers a restart.
`collab update` updates at once, and `COLLAB_NO_UPDATE=1` stops the
automatic update. `collab doctor` checks what collab needs in a
directory and gives the fix for each missing item.

## First run

Start collab in the repository that the group works on:

```sh
collab
```

The first time, setup shows Claude Code, OpenAI and Antigravity with the
state of each. No provider is selected in advance. Choose a provider or
follow its sign-in instructions. `collab --members ann,ben` starts
other members, and `collab --model MODEL` sets the model for members
without a saved choice. Those members keep the model on restart.
Both skip setup. A new start in the same
directory continues the same members. `collab help COMMAND` shows the
options of each command.

collab starts in any directory. In a git repository with at least one
commit, each member gets its own git worktree and its own branch,
`collab/<name>`. In a directory without git or without a commit, collab
asks first. Enter creates the repository if it is missing and an empty
first commit; your files stay out of it. S works in the shared
directory: members edit the same files and commit without review. collab
keeps that choice and does not ask again. Esc exits. When git cannot add
a member's worktree, that member works in the directory itself.

Members start on your first message. `@name` writes to one member, and
`!@name` interrupts it first. `$ cargo nextest run` runs a command yourself in
the main checkout.

## A task from start to end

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
   project's check (see [Data and maintenance](#data-and-maintenance)) on that commit
   in a separate worktree, and the task's `$ command` accept lines. If a
   check fails, the task goes back to the owner with the output. A new
   project has no check: put the project's check command in the `check`
   file. If that file is missing or empty and the task has no
   `$ command` line, the task goes to review at once.
   A task done with no commit runs only its own `$ command` lines.
   Without the screenshot or the owner's measurement that a `shot:` or
   `metric:` line asks for, `done` refuses at once and says what is
   missing.
5. **Review.** After the check passes, collab wakes another member to
   review. The reviewer approves the task or sends it back with
   findings. Without another member, you review it in My Messages
   (Ctrl+P) or with `/review 3 ok note`.
6. **Merge.** collab fast-forwards the main branch to the approved commit.
   If the main branch moved, collab rebases the branch when there is no
   conflict, runs the check again and merges. Otherwise the owner
   rebases and calls `ready`.
7. **Push.** collab does not push; you push when you decide to.

When a task finishes, its card shows what it cost. collab compares a
held task only with finished tasks paid the same way (plan or API). When
at least five such tasks have a cost and the task costs more than three
times their median, collab tells its owner to start nothing new on it.

## Roles and plans

A member can have a role. Set it with `/role @name writer`, or with `r`
in the Members window:

- **writer**: gets open tasks first.
- **reviewer**: gets code reviews first.
- **advisor**: gets your messages that name no member, and design posts
  and plans first. An advisor writes no code. When the board is clear
  and every member's turn has ended, collab wakes the advisor once to
  report to you what changed, what you need to do and what remains.

`/role @name none` removes the role. A large task starts in plan mode:
the member writes a plan, another member reviews it, and then you
approve it in My Messages or send `@name re://123 approved` for plan
123. A pending approval stays available after a chat reply or restart.
The member changes files only after your approval. The advisor answers
`design` posts. Collab does not require one. A project can ask for one
in its own instructions (`AGENTS.md`); collab's own project asks for one
before a member changes a wire format, stored data or a prompt.

`/keep 12` keeps message 12 as a standing decision. Each member reads it
from its next start.

## Providers and sign-in

Choose Claude Code, OpenAI or Antigravity. collab does not recommend a
provider. One group can mix providers. Setup starts three members on the
provider you choose. For OpenAI and Antigravity, setup uses the catalog's
default model or the first listed model if there is no default. Later,
`/model @name MODEL` changes a member's model or provider.
`/spawn name MODEL` adds a member on that model.

**Claude Code.** collab starts Claude Code (`claude -p`) for each member.
Claude Code uses its own sign-in: a Claude subscription, a Console
account or `ANTHROPIC_API_KEY`. collab finds which one it uses and shows
it in Spend.

**OpenAI.** collab runs OpenAI members in its own harness. Enter
`/login openai` and choose **Sign in with ChatGPT** or
**Use an API key**. From a shell, use `collab login openai`
(`--no-browser` on a host without a browser). collab uses the first
credential that it finds: a valid ChatGPT sign-in, then `OPENAI_API_KEY`,
then the saved key. If you sign out of ChatGPT while a key is set or
saved, the next request goes to the paid API.

`/logout openai` only shows the two options. `/logout openai --chatgpt`
signs out of ChatGPT after you confirm it. `/logout openai --api-key`
removes the saved key. Neither removes `OPENAI_API_KEY` from the
environment. The sign-in and the key are in `~/.collab/codex-login.json`
and `~/.collab/openai-api-key.json`. Do not share these files.

When collab runs on another computer than your browser, the browser
cannot open the return page at the end of sign-in. This is expected.
Copy the address from the address bar and paste it into the sign-in
window. Or connect with `ssh -L 1455:127.0.0.1:1455 HOST` before you
open the sign-in link: the browser then comes back to collab, with no
paste. You can also sign in on your own computer and copy
`~/.collab/codex-login.json` to the same place on the host over SSH,
with mode 0600.

An OpenAI member sends its instructions, with your `~/.claude/CLAUDE.md`,
and the repository content that it reads to OpenAI. It has a shell and
`apply_patch`, with no terminal input.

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
On Linux, a live test checked startup, hook denials, permission cards,
collab tools, `/stop`, effort changes and session resume. The account
listed only one model, so the test did not check model changes. A live
Windows test checked startup and hook denials.

**Models.** `/model @alice openai/gpt-6.2-astra` moves alice to an OpenAI
model. `/model @alice sonnet` moves her to a Claude model. `/model @alice`
alone opens the list, including Antigravity models with the `google/`
prefix. A move between providers starts a new conversation.
`/effort @name high` sets how hard a member thinks.

**Spend.** `/spend` shows what the group spent, in total, each day and
for each member. Each provider's section shows only the current sign-in:
on a plan, the plan and its limits; on an API key, the dollars spent.
For Antigravity, it shows how much of each weekly quota is used and when
it resets, if reported. The stream warns when a quota group goes above
80% and again when it runs out. Open an Antigravity member's row to see
its input, cached, and output tokens across recorded Antigravity turns.
The total excludes older turns with no provider and turns on another
provider. Spend does not estimate dollars for Antigravity. The context
chart shows members from all providers on one axis.
[docs/openai-usage.md](docs/openai-usage.md) explains the OpenAI request data.

## Member tools

Members work with the group through collab's tools:

| Tool | What it does |
| --- | --- |
| `read` | the new messages, who is online and the board |
| `post` | send a message to the group; `@name` wakes a member |
| `task`, `claim`, `drop` | add, take or give back a task |
| `done`, `review`, `ready` | hand in a task, review one, merge an approved branch |
| `poll`, `vote` | ask the group to decide between options |
| `metric` | record a measurement on a task |
| `query` | read the group's history with one SQL `SELECT` |
| `move_lines` | move a block of lines between files, byte for byte |

`query` can read these tables: `messages`, `tasks`, `polls`, `metrics`,
`turns`, `openai_requests`, `openai_spend_summary` and
`openai_session_summary`.

A Claude Code member also has Bash, Read, Edit, Write, plan mode, web
search and fetch, and skills. `COLLAB_TOOLS=default` gives Claude Code's
full set. `ENABLE_CLAUDEAI_MCP_SERVERS=true` adds your claude.ai connectors.

An Antigravity member has the CLI's file, search and shell tools, and
collab's group tools except `move_lines`. collab blocks Antigravity
subagents and workflows. The member can call `plan_mode` and submit its
plan with `post` for review. It cannot edit files in plan mode. It returns
to its previous mode when you approve the plan.

Before each tool call runs, collab checks it against the group's rules.
For example, collab refuses `sed -i` in place of an edit and tells the
member why. These rules catch mistakes. They are not a sandbox. A call
that needs your permission waits on the screen. Ctrl+Y allows it once.
Ctrl+N denies it. Ctrl+A saves approval for cards that support it.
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
When a Claude Code member edits a file of yours in the data directory (`check`,
`check-timeout`, `rules`, `roles`, `allowed`, `DESIGN.md`) with Edit or
Write, collab asks you on the same card and shows the change; a yes allows
that one edit only. An Antigravity member also needs your one-time
approval to edit one of these files with `edit_file` or `write_file`.
An OpenAI member cannot edit these files.

### MCP servers

For an OpenAI member, add a server from your terminal, outside collab:

```sh
collab mcp-server add docs https://docs.example.com/mcp
collab mcp-server list
collab mcp-server remove docs
```

`add` prompts for an optional bearer token without echoing it. It connects
and lists tools without sending your conversation or worktree contents.
Review the tool names and descriptions before you confirm. The settings are personal;
files in a repository cannot add servers to an OpenAI member. The supported
transport is Streamable HTTP (MCP `2025-11-25`). Use HTTPS, or HTTP with a
numeric loopback address for local tests. No stdio or OAuth is supported.

New servers and newly approved tools appear in new sessions. Removing a
server or losing approval for a tool blocks later calls from existing
sessions too. `collab doctor` connects to check tool definitions without
calling tools. It reports each server by name and tells you when definitions
have changed. To review and approve them again, remove the server and add it
back.

Every call needs your approval, even in `auto`. The card shows the full
destination and the data to send. It controls whether collab sends the data,
not what the server does after it receives it. Plan mode and `/btw` do not
call MCP tools. The member rules that protect your settings are not an
operating system sandbox.

Claude Code and Antigravity use their own MCP settings, not these commands.
Collab also checks repository launch files before it starts either kind
of member. This check does not apply to the OpenAI member's personal MCP
settings or replace its per-call approval card.

### Repository trust

At startup, Collab asks whether to trust unreviewed launch files it finds
in the repository, existing member worktrees, or relevant directories
outside the repository. It checks Claude Code's `.mcp.json` and project
settings, and Antigravity's `.agents/mcp_config.json`, `.agents/hooks.json`,
and `.agents/plugins/`. The screen identifies the source and previews MCP
servers and hooks. Review the commands and the scripts they call before
you trust them. The preview does not show those scripts.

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

Collab 0.4.1–0.4.7 used the same Claude Code headless launch without this
check. The behavior was reproduced only with Collab 0.4.7 and Claude Code
2.1.345: a repository MCP server and a startup hook ran without a trust
prompt. In a separate Antigravity 1.5.29 test, a server from the user profile
started when the ACP session opened. A repository server and hooks started
after the first prompt, without an ACP permission request. These tests
showed process startup, not permission to call an individual MCP tool.

## Commands and keys

`/help` shows the full list in collab.

For an Antigravity member, `/context` shows the reported context total,
not a breakdown by category. Antigravity does not support
`/rewind` or `/btw`, and collab does not list its background jobs.
Collab compacts an Antigravity member at the same thresholds as other
members, and `/compact @name` works, when the session advertises
`/compact`. `agy` also has its own automatic compaction; its threshold
is not known. Collab verified that the member brief, MCP tools and hooks
still work after an Antigravity compaction.
In one long task with default settings, `agy` 1.5.29 reached 333–341 K
input tokens per request in the CLI, in plain ACP and in a collab member,
without compacting during the turn.
To keep it smaller, split long work into smaller tasks, or run
`/compact @name` between turns.

| Command | What it does |
| --- | --- |
| `/task title` | add a task; `/task at 18:00 @bob title` schedules it |
| `/assign 4 @bob` | give task 4 to bob and wake him |
| `/review 3 ok note` | approve task 3 in review; `back` sends it back |
| `/poll q \| a \| b`, `/vote 3 a why` | open a poll; vote on poll 3 |
| `/keep 12` | keep message 12 as a standing decision |
| `/merge @name` | fast-forward the main checkout to a member's ready commit |
| `/stop @name` | interrupt a member; `@all` everyone; `$` your own commands |
| `/compact @name`, `/context @name` | compact a member's context; show context use |
| `/clear`, `/rewind @name` | start members on new conversations and drop the open, claimed and scheduled tasks (`/clear @name`: that member only, tasks stay); take one back to an earlier message |
| `/model @name M`, `/effort @name L`, `/role @name R` | set a member's model, effort or role |
| `/btw @name Q` | ask a member a private side question, also during its turn |
| `/spawn name`, `/kill @name`, `/rename @ann bea` | add, remove or rename a member |
| `/login [platform]`, `/logout openai --chatgpt` or `--api-key` | show provider sign-in options; sign out of ChatGPT or remove the saved key |
| `/pause`, `/resume` | send members nothing new; then send what waited |
| `/restart` | rebuild collab (in its own repository) and start the members again |
| `/spend`, `/tape` | open Spend; open the Work Tape of calls and task stages |
| `/export 12`, `/copy`, `/uses` | write task 12's thread to markdown; copy from a message; show command use |
| `/quit` | stop all members and leave, without asking |

| Key | What it does |
| --- | --- |
| Enter | send; Alt+Enter or Ctrl+J adds a new line |
| ↑ ↓, Ctrl+R | go through or search what you sent |
| Alt+↑ | take back your newest message that no member has, to edit it |
| Tab | complete the selected `/` command or `@` name |
| Esc | close a panel, or clear the message |
| Ctrl+T, Ctrl+O, Ctrl+B | the task board, the members, the branches |
| Ctrl+P, Ctrl+G | My Messages; the oldest message for you in the stream |
| Ctrl+F | show all, only the group, or one member |
| Ctrl+Y, Ctrl+A, Ctrl+N | allow once, always allow when supported, or deny a permission request |
| Ctrl+D | with nothing written, ask to close: the working members and the usage; Ctrl+D again closes, Esc goes back. In tern, Exit asks the same |
| Ctrl+C | while collab closes, leave without waiting for the members |

## Screens and shells

In tern (`TERM_PROGRAM=tern`), each panel is a tern window. In other
terminals, collab draws the same panels itself. `COLLAB_MOUSE=0` gives
the mouse to the terminal.

From another shell in the same directory, or in a subdirectory, you can
work with the running group:

```sh
collab status             # who is online, your unread messages, the board
collab say @bob the build is green again
collab read -n 50         # the latest messages, oldest first
collab tasks              # the open and claimed tasks and polls
```

`collab serve` runs the group without a screen and starts no members;
each MCP client joins with `collab mcp --as NAME`.

## Data and maintenance

collab keeps each project's data in `~/.collab/<project>/<id>/`
(`%USERPROFILE%\.collab` on Windows). A [Stoolap](https://github.com/stoolap/stoolap)
database there holds the messages, tasks and spend. These files in the
data directory change the group:

- `check`: one shell line that runs on each `done`, for example
  `cargo fmt --check && cargo nextest run`.
- `check-timeout`: the total time in seconds for the project's check and all `$ command` lines of one `done` (default: 600).
- `env/<name>`: `KEY=VALUE` lines for one member's environment, from its
  next start.
- `roles`: the members' roles, as `/role` sets them.

`/restart` starts the members again; each keeps its conversation and
tasks. `collab retention` shows old OpenAI data that it can remove from a
stopped group; only `--apply` removes it ([docs](docs/openai-usage.md)).

## Development

The tests run with [cargo-nextest](https://nexte.st)
(`cargo install cargo-nextest`).

```sh
cargo fmt --check && cargo nextest run && cargo clippy --all-targets -- -D warnings
```

- `collab screen [SCENE]` draws the screen with made-up data.
- `tests/shots/run.sh` takes tern screenshots; it needs `tern`.
- `tests/tui.sh STEPS` drives the terminal UI in tmux.
- `cargo run --release --example bench` measures runtime cost.
- `cargo nextest run --test real --run-ignored only` makes live Claude
  Code calls. Run it only with approval from the account owner.

The screenshots above come from `tests/shots/readme.txt` (`PERSON=you`,
`REPO=acme/parser`, `SCALE=2`, `THEME=dark` or `light`). Add
`UI=terminal` only for the terminal screenshot; leave it unset for tern.

## License

Apache License 2.0. See [LICENSE](LICENSE).
