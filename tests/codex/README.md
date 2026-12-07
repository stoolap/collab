What codex app-server (codex-cli 0.172.0) said in task 755's spike, run by hand on a scratch collab group: the fixtures the Codex member's parser and the rules hook are tested against.

- `events.jsonl`: one of each notification and server request a member's turn brings, as app-server sent them over stdio (`codex app-server --listen stdio://`). The order follows the spike's runs, so the thread ids change partway through. Long text is cut, and the account's credit balance is zeroed.
- `hook.jsonl`: what Codex gives a `PreToolUse` command hook on stdin, for an `apply_patch` edit and two shell commands. Shell commands come as `Bash`, with `tool_input.command`, as Claude Code's do.

The settings the spike found:
- collab's MCP server answers with no approval card under `mcp_servers.collab.default_tools_approval_mode="approve"`.
- A hook given with `-c` runs only once it is trusted. App-server ignores `--dangerously-bypass-hook-trust`, so the hook's `currentHash` from `hooks/list` goes in as `hooks.state={"/<session-flags>/config.toml:pre_tool_use:0:0"={trusted_hash="…"}}`.
- `workspace-write` keeps a worktree's shared git dir read-only even when it is listed as a writable root, so every commit asks for an approval. A member runs `danger-full-access`, with collab's hook as its guard, as a Claude Code member does.
- `collaborationMode` (plan mode) needs `capabilities.experimentalApi` on `initialize`. The plan arrives as an item of type `plan`.
