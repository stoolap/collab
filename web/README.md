# Collab web development

Run `sh web/check.sh` from the repository root. It runs the TypeScript check,
Vitest, and the Vite build. It needs Node.js 22.12 or later in 22.x, 24.x, or
26 and later, plus npm and Perl. Cargo does not use these tools.

The check uses `npm ci --ignore-scripts` once per dependency set and Node
version. It keeps the latest complete install in `/tmp/collab-web-<uid>`.
The check discards its build output and does not write to the checkout.

`src/screens` can use `src/core`, `src/engine`, and `src/link`. The three
lower layers do not import each other. Keep the engine independent of React
and the browser view. Keep core components independent of Collab and TSP.
Put tests for the engine outside its source directory so the engine itself
does not depend on test tools.

## Core components

`src/core/values.ts` holds every colour, size, font, shadow and duration. The
components read them only as CSS variables. A test fails on a literal value
anywhere else in `src/core`. A theme is a table of colour roles. A test checks
that every text role reaches WCAG AA on each background it is read on.

`catalog.html` shows each component in its states. Open it with
`?theme=github-light` or `?theme=github-dark`. Add `&values=alt` to draw the
same components with a second values file.

## Frame and decision desk

`frame.html` shows the screen's frame with sample data: the top bar, the task
rail, the talk with what waits and the composer, the decision desk and the
foot. Add `?desk=43` (a review), `?desk=127` (a plan) or `?desk=131` (a
permission) to open the desk, and `?theme=github-dark` for the dark theme.
`src/screens/frame/Frame.tsx` takes each part from outside and knows no
engine or TSP. `sample.ts` holds the sample; `NOT_IN_TSP` names each field it
shows that TSP does not send today. The frame uses the values only, as the
core does, and the same test checks it.

## The clickable draft

Run `sh web/day.sh` from the repository root. It builds the draft and prints
the address to open, `http://127.0.0.1:4780/frame.html?day` or the next free
port. VS Code forwards that port over Remote-SSH; open it in the Simple Browser
for the narrow panel. Ctrl+C stops the server and removes its build.
`sh web/day.sh --record` records the day again with the Rust test first; its
build goes to `/tmp/collab-web-<uid>/target` unless `CARGO_TARGET_DIR` is set.
The server uses Node only, so `sh web/check.sh` runs while the draft is open.

`frame.html?day` plays `fixtures/paper-kite.jsonl` at its own pace, with
**Pause** and **Start again**, in every part of the frame
(`src/screens/frame/DayFrame.tsx`): the talk, the members (the tray), the
tasks (the task list), what waits, the desk, the queue and the bar. Each click
goes to a fake end (`fake-end.ts`) that records its node and action; **Sent**
in the replay's bar lists them, and nothing leaves the page. A decision sent
stays closed, saying what was sent, until the recording closes it. The fake end
echoes each edit of the draft 100 ms later; only the newest echo counts. What
the recording does not carry (while you were away, the review with its
criteria and files, the cost) comes from the sample and says **Sample**.

## TSP replay playground

Serve the Vite build and open `replay.html`. Replay the short example or
select an SDK `.jsonl` file from disk. The playground renders plain HTML and
does not send actions, run scripts from the recording, or load Tern styles.
Use **Next message** to advance just one envelope. **Replay to last frame**
leaves the surface open for inspection; the next message closes it.

See [fixtures/README.md](fixtures/README.md) for the Rust command that exports
the long example. Run `COLLAB_WEB_LONG_FIXTURE=/tmp/…/transcript.jsonl sh
web/check.sh` to test it; the test reports a skip without that variable. The
ordinary check tests the same eviction pattern with 500 synthetic entries.

Use `replay.html?bench=full` or `replay.html?bench=window` for the same 20,000
synthetic rows and scroll path, with all rows mounted or with a fixed-height
window. The result is JSON below the controls. This measures browser scrolling;
it does not extend the real recording's 300-row render window.

## Component replay

Open `tsp.html` to replay the same records through the core components.
Switch between the light and dark themes. **Review** logs the action ID
locally; nothing connects to a group. The recorded draft is read only.
An approval card's Allow, Always and Deny are open, each with its own
label; the `scopes` look, which picks a scope first, is not implemented.

The talk (`main`) goes through `TspStream`: each message is one line of
square, name and time, then its text and cards; a task event is a line, not
a card; a run of settled tool calls folds under one line that names every
changed file. A running or failed call stays open in its place, and a call
that settles is not mounted again when it joins a fold.

For an integrated screen, create one `TspStore` per surface and feed it
each `Replay` update. Clear the store when the surface closes. Place
`TspRegion` with a root node ID (such as `main`, `dock`, or `layer`) in each
slot. Keep scrolling and placement in the surrounding screen. Do not mount
the same region twice. `registry.json` lists what the binder renders and
why the other entries are still pending. `key` has already been resolved
into the node ID in the recording.

Open `tsp.html?bench`, select the long record, and replay it. The JSON
reports model application and synchronous DOM update time in milliseconds
per frame. It does not measure browser layout or paint.
