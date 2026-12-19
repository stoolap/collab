# TSP replay fixtures

## Paper Kite demo day

Generate a 98-second SDK recording of the sample group. The test starts no
members and writes no file in the
checkout. It verifies the recorded cards, streamed text, and decision holds.

```sh
dir=$(mktemp -d /tmp/collab-web-day.XXXXXX)
COLLAB_WEB_DAY_DIR="$dir" cargo nextest run --locked -E 'test(sdk_web_day_fixture)'
printf '%s\n' "$dir/paper-kite.jsonl"
```

Use each JSONL line's `t` in milliseconds from playback start. The old plan,
question, poll, and permission each stay open for at least ten seconds. The
replacement plan is still open in the last view; the final `x` closes the SDK
surface, not the plan. Only clock values are normalized after recording.
Thought, Write output, and the reply grow in small chunks every 90 ms. Write
grows to 30 lines in just over five seconds, overlapping the reply. The reply runs
for more than six seconds and splits a table row, a code fence, and bold text
across updates.

The web tests check plan replacement and incremental Write output, and play
`paper-kite.jsonl` through `mountTsp`. You can also open it in `framework.html`. The Rust test
`checked_in_web_day_has_every_scene` checks the recording; copy a fresh
export over it when the day changes.

To capture one short Paper Kite scene in the current live web layout, run
this from the repository root:

```sh
sh web/today.sh /tmp/paper-kite-today
```

The command runs the offline Rust browser fixture and replays its inline TSP
bytes through a fake local connection to `live.html`. It writes
`paper-kite-today-light.png` and `paper-kite-today-dark.png` at 1440×900.
No live group or member account is used. Use the web checks' Chromium install,
or set `CHROMIUM` to the path of a Chromium executable.

Add `--rail` after the screenshot directory to check the toolbar and capture
the expanded rail, project files beside it, the narrow composer fallback and
a second Rust scene with a poll, pause, restart and addressed draft. The check
reads the unread and member counts from the drawn Rust frame. The project
listing comes from a fake local response.

Use `--panels` instead to drag the right panel edge in Chromium. It captures
My messages at the default, maximum and minimum widths, with the rail expanded,
and in a narrow window without a handle. It also captures Tasks after a drag.
Each scene is captured in light and dark.

`../registry.json` lists the node kinds, properties, and roles that collab
sends. The Rust view tests and the screen corpus check it against collab's
views. `src/tests/kind-fixtures.test.ts` checks that the library takes each of
its kinds and properties.

## Unknown kinds and properties

`unknown-prop.jsonl` is Tern 0.9.60 with three buttons: a plain one, one with
a property Tern does not know, and one inside a kind Tern does not know. Tern
sends the click of the first two. It rejects the third's `add` with an
`error` event, so that button is never drawn. The web sends the same two
clicks; it draws the unknown kind as a placeholder whose controls take no
action.

## Collab screen corpus

Run the SDK recording test to export the screen recordings and their inventory:

```sh
dir=$(mktemp -d /tmp/collab-web-screens.XXXXXX)
COLLAB_WEB_SCREENS_DIR="$dir" cargo nextest run --locked -E 'test(sdk_web_screen_corpus)'
printf '%s\n' "$dir"
```

The recordings include the conversation and decisions (Paper Kite), tool
output, task, member, inbox, model, effort, spend, review, help, setup, sign-in,
endpoint and close views. Each file has its own surface open, collab stylesheet,
frames and close. The SDK is pinned at 0.2.0. No Tern process, Node, member,
account or endpoint check is needed. Setup uses a fake route check; its export
shows the provider list, not a live account or model-loading result. The form
scenes do not submit. The test checks that a fake pasted credential is masked.
The longer exports stay outside the repository.

`dock.jsonl` is the export's `dock` scene, kept here for the Chromium check of
the Reader dock: four checks, a long task in the status row, eleven members and
a suggestion, drawn on the web page's inline surface. The corpus test fails when
the view no longer draws this copy, apart from elapsed times; copy a fresh
export over it.

`inventory.json` counts node additions by kind; property writes on additions,
sets and text changes; and node role writes. These are wire counts, not counts
of nodes on screen at the end. `unrecorded` separates registered kinds,
properties and roles that the sample did not send. The test rejects any kind
without a recording, any unregistered node vocabulary, and any missing property
not explained in `corpus-exceptions.json`. An exception describes a sample gap,
not a claim of web support. The Rust view tests still check the registry when
they draw variants outside the corpus.

## Recorded changes

`recorded-changes.jsonl` is written by hand in the shape of collab's tool nodes,
for the Recorded changes window of a run's change count. Three runs: one with two
edits to one file, a write, a failed and a stopped edit, an edit inside a task
and a count without a diff; one with a single edit; one still working. The
web tests and the Chromium check play it, and `tern shot` replays it with
`surface-play` to compare Tern's window with the web's.
