---
title: MCP servers
---
# MCP servers

Add a server for all members from your terminal, outside Collab:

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
the contents of the file. Collab starts no shell. On Windows, `add`
refuses a `.cmd` or `.bat` file. Name the program that the script runs.

Each local server has one working directory, `NAME.run`, in Collab's
personal MCP directory. Discovery and all members use this directory,
not the repository. Its files stay between processes. On Unix, you
must own the directory and its mode must be 0700. `remove` deletes it
only when it is empty. Otherwise it reports where the files remain.
`add` refuses a name whose directory holds files.

The server gets a short list of variables from Collab's environment
(on Unix: `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `TERM`, `LANG`,
`TMPDIR`) and each `--env` variable. Collab asks for each `--env` value
at a hidden prompt and saves it like a token.

A command runs only at `add`, to list its tools, and for a call that you
approved. Each member gets its own process for each server, and the process
stays for the member's next calls. The process ends at `/clear @name`, when
the member is removed or renamed, and when Collab closes. It also ends when
a call fails or stops in a way that leaves the server's state unknown.
After `remove`, the process ends at the next MCP step: a call or a new
conversation. A new process loses what the earlier one kept in memory; the
files in its directory stay. If the member called the server before,
the first result from the new process says so. A server that ignores
the end of its input can stay alive if Collab stops suddenly; this was
seen on Linux and Windows. Local servers were measured on Linux,
macOS and Windows (ARM64) with test servers. A real Stoolap server
(`npx -y @stoolap/mcp`) was measured on Linux and macOS, not on Windows.
With npm's default settings it lists its tools but cannot open a
database, because npm does not run the install script of
`@stoolap/node` (stoolap-node#14). Add `allow-scripts=@stoolap/node` to
`~/.npmrc` before you add it.

New servers and newly approved tools appear only in a new conversation. To
start one for a member, type `/clear @name` in Collab. `/restart` continues
the old conversation without them. Removing a server or losing approval
for a tool blocks later calls from existing conversations too.
If a remote server changes or adds tool definitions, Collab tells the group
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
Antigravity members get the tools from Collab's own MCP server, so Claude
Code shows `mcp__collab__<server>__<tool>`. The server address and
token stay in Collab. Collab sends each request and runs each command.
A member does not get a tool whose full name is longer than 64
characters. `collab doctor` names each such tool. Tool call lines and
approval cards show the server and tool name.

Calls ask for your approval by default, even in `auto`. The card shows the full
destination and the data to send. It controls whether Collab sends the data,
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
call these tools. If Collab stops while a call runs, it does not send
the call again. The member reads the saved result or sees that the
result is unknown. The personal MCP integration does not accept servers
from repository files. It does not support server requests, resources
or prompts. The member rules are not an operating system sandbox.

Claude Code and Antigravity members also keep the MCP servers in their own
settings. Collab does not change those servers or show a card for them.
Collab checks repository launch files before it starts either kind of
member. This check does not apply to the servers added here or replace
approval for personal MCP tools.
