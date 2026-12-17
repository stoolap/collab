# TSP kind and gesture fixtures

Each `KIND.jsonl` here is a small TSP program that shows one node kind, in
the recording format of `../README.md`. It does not name collab or use
collab's roles. The fixtures cover the 47 kinds that collab sends. A
fixture shows the documented props of its kind, the props that collab sends
and edge cases (unknown values, empty content, streamed text). The synthetic
`work-fold.jsonl` scene tests web transcript folding; it has no Tern events.

The same file goes to both clients:

- **Web:** `parseRecording` and `Replay` read it like any recording.
  `src/tests/kind-fixtures.test.ts` plays every fixture. It requires a fixture
  for each kind and reports orphan recordings and unpaired event files by name.
- **Tern:** `play.mjs` writes the file's `out` lines to its terminal as TSP
  APC strings at their `t` (ms). `in` lines are what Tern answered when
  the fixture was written; they are not sent.

## Shoot them in Tern

```sh
sh web/fixtures/kinds/shoot.sh [--out DIR] [--size WxH] [KIND...]
```

The script draws each fixture in an offscreen `tern shot` session, in the
light theme and then the dark theme, at 1000×1000 by default. It writes
`KIND.png`, `KIND-dark.png` and Tern's `KIND.layout.json` for each fixture
to DIR (default `$TMPDIR/tern-kinds`). It also writes `TERN-VERSION`. Tern's
settings, state and caches go to a new temporary directory, so the
person's Tern settings change nothing and their open sessions are not used.
The run fails when Tern answers a fixture with an `error` event.

**Tern version:** the fixtures were written against the docs of
`tern 0.9.59 (121fc3e)` (`tern docs elements/...`) and shot with that build.
When Tern updates, shoot them again and compare.

## Record Tern's events

```sh
sh web/fixtures/kinds/events/record.sh [KIND...]
```

`events/KIND.gestures` lists pointer or keyboard actions on `KIND.jsonl`, one
per line. In an offscreen session, `play.mjs` writes the Tern replies to
`events/KIND.events`. Web tests make the same gestures and compare the replies.
Record `tray-keyboard` with this same command. It keeps a 90 ms gap between keys
so two Left presses can enter the tray. Adjacent `k` entries can be grouped.

## What Tern does that the files do not say

- **`tray-keyboard`:** `tray.peek` does not change the visible peek until the
  program sends a frame. Enter on a finished row sends `tray.open` from the tray,
  not the row's pointer action. The events came from Tern 0.9.59 (`121fc3e`).
- **`tool`:** Tern folds a run of calls under one line: "Worked for 4.2s"
  for settled calls (a single call too), "Working" while one runs or asks.
  Only an asking call in `scopes` look shows whole. The fixture splits the
  calls into runs with text lines, so each run folds on its own.
- **`image`:** the blob arrives in a `b` message (its body is base64, not
  JSON). The web replay does not take `b` yet, so the web test skips it
  (task 1980).
- **`el`:** an unknown tag gets an `error` event (`unknown el tag script`).
  The fixture sends `<script>` as text and forbidden attributes
  (`onclick`, `style` with `url()`) on an allowed tag. Its form holds a
  nested form with a same-named radio, a disabled and a nameless checkbox:
  Tern's recorded `values` leave the nested form, the disabled and the
  nameless controls out. A click on a checked radio sends nothing.
- **`item`:** each click of a double click sends `select` (the docs say only
  the first does), then `activate`. An item with its own `click` action sends
  that action once for a double click, after the `activate`; the web sends
  it before, as the browser's first click comes first.
- **`editor`:** the gestures use Tern's harness key names, where `Meta` is the
  Ctrl key and `Control` is Super. `len` counts the edits Tern sent before,
  not the keys typed. A click measures its offset in that text, so a click
  in a field Tern emptied sends nothing. PgUp and PgDn reach the program in
  this `screen` surface; only an inline surface pages `main` with them.
- **`toast`:** a toast leaves after 2.2 s (5.2 s for an error, 6 s with an
  action). The shot waits 1.5 s after the last frame.
- **`overlay`, `picker`:** these are in the `layer` region.
  `status`, `seg`, a `hud` checklist and the composer `editor` are in the
  `dock` region.
- **`block`:** Tern shows the `native` child when Settings › Terminal ›
  Native command output is on, else `raw`. The Native/Raw toolbar shows
  only on hover. collab sends no `exit`, `took` or `state`.
