---
title: Screens and shells
---
# Screens and shells

Type `/skill-name` to use a member's skill.

In Tern (`TERM_PROGRAM=tern`), Collab uses Tern's own panels. In other
terminals, Collab draws its own panels.

In Collab's terminal front end, drag to select text. Release to send it to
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
  permission card. When Tern brings Collab over your tab, the window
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
idle for 240 seconds, Collab writes one recap line at the end of the
stream (`※ recap: …`). It reminds you of the goal and where the work
stands, and gives one next step if known. It comes once until there is news again. The advisor's
model writes it (else the first member whose model can) from a short,
masked list of the group's records, in one request of a few hundred
tokens with no tools and no member's conversation; the request counts
in `/usage`. With no such member, or when the request fails, Collab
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
- Collab follows Tern's 12-hour clock setting when Tern reports it.
  Tern can pace the display of streaming replies when it supports that
  feature. Collab does not redraw a hidden pane while Tern reports it
  hidden. If a user action arrives while Tern still reports the pane as
  hidden, Collab draws again without waiting for a visibility update.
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
collab read --json -n 50  # the same messages, one JSON object per line
collab tasks              # the open and claimed tasks and polls
collab lock build -- cargo build  # hold a named resource until the command ends
collab locks              # list current holders and waiters under COLLAB_HOME (Linux/macOS)
```

{% include release-note.html after="0.9.2" %}

Each object of `collab read --json` has these fields:

- `id`: the message's number.
- `author`: who wrote it.
- `kind`: what it is, for example `say`, `finding` or `task`.
- `at`: its time in UTC, for example `2026-12-29T15:04:05.123Z`.
- `task`: the number of the task it is about, or `null`.
- `body`: its whole text.

Commands that wait for the same lock get it in the order of their arrival.
Use a harness background job if lock wait plus work can exceed its foreground timeout.
The lock ends when the executed command exits, even if it leaves children running.
Commands that close or reuse the inherited lock descriptor can release the lock early and are not supported.
For several steps under one lock, use `collab lock build -- sh -c 'cargo fmt --check && cargo nextest run'`.

Members also have `collab verify`, which keeps the result of a test for
their task. See [Test results of a member](member-tools.md#test-results-of-a-member).

`collab serve` runs the group without a screen and starts no members;
each MCP client joins with `collab mcp --as NAME`.

## Messages from you and from members

`collab say` speaks as you, so Collab refuses it to members. A member uses
`post` for its own group. For the group of another project, it uses `post`
with `to`, and you approve each message. See
[Messages to another project](member-tools.md#messages-to-another-project).

## Return to unread messages

When you return to a conversation you left open in Web or Tern, Collab
scrolls to the first new message. If you leave the conversation before it
shows those messages, they stay unread. A conversation opened from search
keeps the match in view and leaves new messages unread.

## Follow a turn

- The turn receipt shows elapsed time and, when known, tokens and cost.
  [Usage](providers-and-sign-in.md#usage) explains what the cost covers.
- After 20 seconds without progress, the member line shows what Collab
  knows. An OpenAI retry can show the reason and a countdown. Other
  providers can show a general wait message. Work may still be running.
- Below the stream, Collab shows up to three recent prompt suggestions,
  one line each. Tab takes the newest when the draft is empty. In Tern,
  click a suggestion to take it. Both take the complete first line even
  if the label is shorter. A member's suggestion disappears when you
  write to that member or it starts a new turn. In Tern, the × button on
  a suggestion removes it and leaves the draft as it is.

## Dialogs and approval

Provider choice, sign-in, saved endpoints, and close confirmations use
the same order: title, contents, then actions. In a narrow Web window, a
picker with a preview puts it below the list.

A command approval shows the full command with its line breaks. If it
is long, scroll the command text above the answers. **Plan** and **Diff**
put their actions in the footer. **Cancel plan** asks for confirmation.

## Check who receives a draft

The recipient line below the composer names the active advisor for a
message with no address. A misspelled name still shows a warning and the
recipients that Collab will use.
