---
title: OpenAI usage data
---
# OpenAI usage data

This page describes the OpenAI request data that Collab keeps in the
group's database and how to read it.

## Token usage by task

The group's `openai_requests` table stores token counts and request
metadata. It does not store prompt text or credentials. Run this query
with the Collab `query` tool in the group. Replace `alice`, task `123`
and message `456` with the task owner, the task ID and the owner's
`done` message ID:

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

The query totals the member's requests from its first claim to that
delivery. It does not total only the requests for that task. Cached
tokens are part of the input tokens, not an additional count. These
counts do not show the allowance that remains on a ChatGPT plan.

`collab retention --apply` removes request rows older than the cutoff
and keeps only their totals in `openai_spend_summary` and
`openai_session_summary`. For a task older than the cutoff, the query
above can return 0 or too few tokens. That result is not the real usage.

A compaction row with HTTP `200` and `error = 'unkept'` received a
response whose summary did not replace the conversation. It is not a
server error or a retry. Its tokens still count.

## Tool calls

The `openai_tool_calls` table has one row for each tool call of an
OpenAI member. A row has the time, the member, its session, the task it
had claimed last, the call's class, the bytes of text the call gave the
model, whether the call failed, and the `id` of its `openai_requests`
row (`request`). It holds no command, path, search pattern or result.

The classes are `read`, `search`, `map` (`collab code`), `edit`,
`build_test`, `collab` (Collab's own tools) and `other`. Collab derives
the class of a shell command from its text and does not keep the text.
A command with more than one part takes one class, the first that fits of
`edit`, `build_test`, `map`, `search`, `read`, `collab` and `other`.

- `edit` counts files in the worktree, not files in a temporary
  directory. A script file that writes from inside is not seen: its call
  is `other`.
- `failed` is also true for a command with an exit code other than 0,
  such as a search with no match, and for a call that did not run.
- `bytes` leaves images out.

`collab retention --apply` removes these rows with the requests that made
them. A row with no `request` goes when it is older than the cutoff. The description of `query` does not name this table yet, but
`query` can read it.

## Table migration backup

When Collab starts with an older database, it saves a dated
`openai-rename-backup-*` directory in the group's data directory. Then
it renames the OpenAI tables. Collab does not delete this backup.

If the migration stops, start Collab again to finish it. If it fails
again, keep the current database. Run `PRAGMA RESTORE` with Stoolap on a
separate copy of the backup directory. Do this before you replace any
group files. Stoolap 0.5.2 restores the next automatic ID to
`MAX(id)+1`. Thus a new row can reuse an ID that was deleted before the
backup ([stoolap#1418](https://github.com/stoolap/stoolap/issues/1418)).

## Removing old request detail

`collab retention [DIR]` shows which OpenAI request detail older than
30 days it can remove. Stop the group first. `--apply` makes a private
backup, checks it, and asks for typed confirmation in a terminal before
it removes anything. `--sessions` shows the OpenAI conversations that no
member holds and that are older than 90 days, in place of request
detail. Spend totals stay. Collab does not remove backups.
`collab help retention` shows all options.
