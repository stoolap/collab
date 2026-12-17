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

## TSP component library

`src/tsp/index.tsx` exports `mountTsp(element, { send, dark })`. Give it a
container with a height. Pass decoded TSP messages to `accept({ dir, verb,
body })`; `send` receives `r` and `e` messages. The caller owns the transport.
Use `theme(dark)` to change appearance and `dispose()` to remove the view.
`framework.html` starts with an independent layout demo. Pick an SDK JSONL
recording to inspect its last drawn frame. The library itself processes `x`
and closes the surface; only the inspection page holds the last frame.

The first nine renderers implement the layout family; `controls.tsx` adds
`button`, `buttons`, `list`, `item` and `field`. Each family brings its own
sheet, which `index.tsx` adds to every surface. Add a renderer with
`renderers: { kind: { View, props } }`. `View` receives the node, its common
DOM attributes, and its children. Use `press(resolve, activate)` for an action
whose target can change while pressed; `resolve` checks the current node on
both press and release. `emit` adds the surface ID and the current node's ID,
unless the event names another node (a list item's `select` names its list).
An action named `name=value` goes as `act` and `value`. Each action of a node
goes once per frame. A kind that sends its
own click event sets `ownClick`, so the common `actions.click` handler stays
off; its press stops at its own element, so an ancestor's action does not run.
A virtual list's rows only select and activate, as in Tern. The
`hello` reply describes only registered renderers; a placeholder is not a
capability. `registry.json` remains the corpus and prototype vocabulary, not
the new library's capability list.

Layout hooks and extents are based on `tern docs elements/layout` and
`tern docs protocol/surfaces` from Tern 0.9.59 (`121fc3e`). Scroll uses native
browser bars and anchoring. The `badge`, `kbd`, `icon` and `avatar` renderers
use browser fonts and web drawings. Other renderers can use `Icon({ name })`
and `Keys({ keys })` from `src/tsp/symbols.tsx` without creating a TSP node.
The icon map covers the standalone fixture and current SDK icon nodes, not
Tern's app, provider and file icon packs. Other names follow the unknown-icon
fallback. Avatars use the same blob store as images and keep their initials
or icon until the picture is available.

`image` reads Base64 `b` records on a secure origin (including loopback).
The mount computes the SHA-256 ID from the bytes and shares decoded assets
between its surfaces until disposal. Raster headers select PNG, JPEG, GIF
or WebP regardless of the declared MIME, with 16 MiB per blob and 4096 px per
side. The cache admits up to 512 IDs and 64 MiB of source bytes per mount.
SVGs require dimensions or a `viewBox` and fit within 256 KiB. The live view
copies allowed geometry and presentation attributes and prefixes local IDs.
SVGs with their own styles, and SVG avatars, use the browser's isolated data
image context. Set `img-src data:` when embedding the view under a CSP.

The web view does not read Tern's disk cache, open `href` or `path`, ship the
`builtin` image, or offer the zoom and annotation viewers. Live SVG does not
accept arbitrary paint expressions, external references, embedded images or
animated SVG elements; surface CSS can animate the allowed shapes. Raster
animation follows the browser rather than Tern's window clock and frame cap.
The `blobs` cache query is not advertised; this path only consumes `b` records.

The text and Markdown renderers use the same incremental tokenizer as the
prototype but draw TSP classes. Text fits end cuts and line clamps with browser
layout; start and middle cuts estimate columns from the current `ch` width, so
wide glyphs and non-monospace spans may differ. Font coverage is the browser's.
The portable Markdown path draws GFM, quote callouts and inert HTML. It does
not run fences, fetch image links, resolve files, or draw Tern's custom
directives, diagram engines, span citations and local action chips; the SDK
corpus does not require those. Fences, `code` and `diff` use the same lightweight
line lexer. It covers common Rust, JavaScript/TypeScript, Python, Lua, shell and
JSON tokens, not Tern's grammar set or multiline highlighting. Unknown
languages keep the original text. Code supports numbered excerpts, marks and
preview; heat, wash, folds, overview, viewport virtualization and delegation of
previews to a parent disclosure are not implemented. Preview counts source
lines, not soft-wrapped screen rows. Diff supports both explicit modes and
defaults to unified; it does not read Tern's Edits setting. Word emphasis
uses the common prefix and suffix rather than Tern's full comparison.
The ANSI view handles SGR, carriage returns, backspace, tabs, erase-line and
OSC 8 labels. It does not run a terminal, open links, implement terminal cell
selection or execute cursor commands. It uses CSS wrapping at pane width and
counts code points for an explicit `cols` cap, so wide glyphs can wrap differently.
The agent layer owns `chatPart` and the status of decorative role nodes.

This entry does not emulate terminal scrollback, `adopt`, or the terminal's
screen-buffer stacking policy. The input task adds focus, reveal and scroll
operations. Text and tool renderers are separate tasks.

Renderers can call `useNodeValue(id, select)` at the top of their component to
read another node on the same surface. Return a primitive or a stable reference.
For example, a row can read whether its parent's `selected` value matches the
row's ID. Unchanged results do not redraw the row.

Each surface has separate sheets, a shadow root and zero-specificity selector
prefixes. Constructable stylesheets parse the CSS off the document. The library
drops external resource functions, fixed or indirect positioning and unsupported
at-rules, and rewrites literal animation names owned by the sheet. Programs
should use literal animation names rather than pass private names through custom
properties. The demo also blocks subresource loads and form submission with a
CSP; a consumer should set its own equivalent policy.

Run `sh web/check.sh` for the unit tests and build. With a Vite dev server on
loopback, run the CSS and layout checks in Chromium:

```sh
CHROMIUM=/path/to/chrome node web/framework-browser.mjs http://127.0.0.1:5173
```

The same run draws each kind fixture that has a gesture file in
`fixtures/kinds/events/`, makes those gestures with the real mouse and checks
that the web sends the events Tern sent for them.

Pass the exported SDK corpus directory and an existing output directory as the
last two arguments to capture the independent demo, conversation, permission
and task panel, and to report stylesheet selector coverage over the corpus's
final views. Add kind names after the output directory to shoot their standalone
fixtures in both themes. Pass `''` in place of the corpus to shoot just those
fixtures and the independent demo. `CHROMIUM_NO_SANDBOX=1` is only for a test container where the
browser sandbox cannot start.
