---
title: Verification notes
---
# Verification notes

These results describe the versions and environments that were tested.
They do not certify other versions, providers, or platforms.

## Antigravity

A live Linux test checked startup, hook denials, permission cards,
Collab tools, `/stop`, effort changes and session resume. The account
listed one model, so it did not test live model switching. A live
Windows test checked startup and hook denials.

The member brief, MCP tools and hooks worked after an Antigravity
compaction. In one long task with default settings, `agy` 1.5.29
reached 333–341 K input tokens per request in its CLI, in plain ACP
and in a Collab member. None compacted during the turn. This does not
establish the threshold for `agy`'s own automatic compaction.

Antigravity 1.5.30 ended a tool call after 180 seconds in the recorded
setup. Collab closes an unanswered approval card after 170 seconds
and sends nothing. The card for a
[message to another project](member-tools.md#messages-to-another-project)
is an exception.

## Repository trust

Collab 0.4.1 through 0.4.7 used a Claude Code headless launch without
the current trust check. The test reproduced that behavior only with
Collab 0.4.7 and Claude Code 2.1.345. A repository MCP server and a
startup hook ran without a trust prompt.

In a separate `agy` 1.5.29 test, an MCP server from the user profile
started when the ACP session opened. A repository MCP server and hooks
started after the first prompt without an ACP permission request.
The tests showed process startup, not permission to call an individual
MCP tool.
