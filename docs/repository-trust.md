---
title: Repository trust
---
# Repository trust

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
start. If the scan times out or fails, Collab does not offer trust. You can
then start without saving trust: each member uses project settings only if
its own trust check passes.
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

## Project instructions that Git does not track

{% include release-note.html after="0.9.3" %}

A member's worktree does not get a `CLAUDE.md` or `AGENTS.md` that exists
only in your main checkout and is not in Git. If the worktree has neither
file, Collab asks you to trust the one in the main checkout (`CLAUDE.md`
first). After you trust it, Collab adds its text to the next message of each
Claude Code member, and again after a compaction. It sends at most the first
32 KiB. The trust screen names the file but does not show its text.

If the file changes, Collab does not send the new text. It tells you to
restart Collab and review the file again. Without trust, Claude Code members
start without these instructions.

## Limits

This check is not a sandbox. It does not pin scripts called by launch files
or prevent changes between Collab's check and the provider's read. A new
prompt after a change is a warning, not a guarantee about what will run.

Separately, member shell rules distinguish read-only operations from writes
more precisely. Repository trust does not grant permission for a member's
shell command.

Older Collab releases did not check these launch files. The recorded
tests verified process startup, not permission to call an individual
MCP tool.
