# Collab web development

Run `sh web/check.sh` from the repository root. It runs the TypeScript check,
Vitest, and the Vite build. It needs Node.js 22.12 or later in 22.x, 24.x, or
26 and later, plus npm and Perl. Cargo does not use these tools.

The check uses `npm ci --ignore-scripts` once per dependency set and Node
version. The cache in `/tmp/collab-web-deps-<uid>` keeps the three newest
installs and does not evict an install in use. Checks and Vite can share an
install. `COLLAB_WEB_DEPS_DIR` names another directory for the cache. The check
discards its build output and does not write to the checkout.
Run `sh web/deps-test.sh` to test the cache without network access.

`src/link` decodes recording envelopes. `src/engine` applies frames and
checks the surface tree. Both are independent of React and the browser
view. `src/tsp` renders that tree. Tests live outside the layers.

See [fixtures/README.md](fixtures/README.md) to export SDK recordings.

## System notifications

Collab writes its OSC 7501 status to the tab, the same record Tern gets.
`src/link/terminal.ts` reads it as Tern does. It ignores unknown keys and
drops a malformed or oversized record without an error. Two fields are
collab's additions for the web and are not part of Tern's protocol:

- `quiet=1` means the person sees the event in Tern, so the tab shows no
  notification.
- `event` is a new number for each ask, plan, message or failed turn. The
  tab notifies once for each number, also when the text is the same.

`src/pages/here.ts` sends `{"ev":"here","here":true}` while the page is shown
and has the focus, and `false` when not. Collab counts a message in the open
conversation as read only while the person is at a page or at Tern.

`src/pages/notify.ts` shows a browser notification for an ask, a plan, a
message, a failed turn and finished work. It does so only while the tab is
hidden or its window has no focus, and once per event. The person turns
notifications on with the composer bar's switch or the offer, and the
browser asks for permission only inside that click. There is no service
worker and no push service: with the page closed, no notification comes.
Collab keeps the group's last port in `web-port` in its data folder, because
a browser keeps the permission per address and port.

## App installation

The live build generates the manifest and PNG icons from the Collab logo and
theme. To check the packaged page, run a disposable group with `collab web
serve` and pass its port and app name to the Chromium check:

```sh
CHROMIUM=/path/to/chrome node web/tools/install-browser.mjs 48123 'example · collab'
```

The check uses both loopback hostnames and both theme colors. It does not pair
with the group. For Safari, check the name and icon in **File → Add to Dock**
on a Mac.

## Structure rules

1. `engine` maintains the tree, `link` decodes the transport, and `tsp` draws
   the view. `live-page` and `framework-page` only connect these layers.
   ([Boundary tests][boundaries]; page scope is checked in review.)
2. Keep application-specific names, IDs, and roles out of the library.
   ([Boundary tests][boundaries].)
3. Give each kind one family. Keep its renderer, props, and CSS in the family
   files; `index.tsx` collects them. A role's props go in its family's role
   table. The TSP core (`src/tsp/*`) imports no family file.
   (Duplicate kinds, tables only in `kinds/`, core imports: [boundary tests][boundaries];
   CSS ownership is checked in review.)
4. Give each decision or drawing operation one implementation: action permission,
   spans, and semantic colors are examples. Call that implementation from each
   place that needs it. (Checked in review.)
5. Import library CSS with `?inline` and apply it to the surface. Do not add library
   styles to the host page. ([Boundary tests][boundaries].)
6. Do not form cycles with runtime imports. Type-only imports are not runtime
   dependencies. ([Boundary tests][boundaries].)
7. Each runtime source file must be reachable from the live page, the framework
   page, or the public site replay. The public replay does not reach a live
   transport and is not in the live package. Keep unfinished source files off
   `main`. ([Boundary tests][boundaries].)
8. The only runtime packages are `@hugeicons/core-free-icons`, `@tauri-apps/api`,
   `marked`, `parse5`, `react`, `react-dom` and `refractor`.
   Import Tauri's `core` only in `link/desktop.ts`.
   Import only named Hugeicons. Do not import the catalog or load icons at runtime.
   Post a design note before adding a package. (Package list:
   [boundary tests][boundaries]; design note is checked in review.)
9. Use Tern recordings to establish behavior. Keep the recordings in `fixtures/`.
   (Checked in review.)
10. Add a shared helper or setting only when a second caller needs it.
    (Checked in review.)

[boundaries]: src/tests/boundaries.test.ts

## TSP component library

`src/tsp/index.tsx` exports `mountTsp(element, { send, dark })`. Give it a
container with a height. Pass decoded TSP messages to `accept({ dir, verb,
body })`; `send` receives `r`, `e` and `k` messages, in the order they
happened. The caller owns the transport.
Set `reader: true` for a centered inline transcript and a dock that keeps the
editor in view. Screen and flow surfaces keep their ordinary layout.
Set `--tsp-sans` and `--tsp-mono` on the mount element to supply the page's
fonts; the defaults are the platform's system UI and monospace fonts.
The live page and recording inspector use the system UI font for prose and
controls and the system monospace font for code, diffs and terminal output.
Both pages take their type scale from `src/tsp/theme.css`. Neither downloads fonts.
Use `theme(dark)` to change appearance and `dispose()` to remove the view.
`framework.html` starts with an independent layout demo. Pick an SDK JSONL
recording to inspect its last drawn frame. Move the **Frame** slider, or focus
it and use the arrow keys, to inspect earlier frames. The library itself
processes `x` and closes the surface; only the inspector holds the last frame.
Unlike Tern, the web draws a placeholder for a kind outside its vocabulary.
In the Work Tape, O fits the window to the whole Tape, as the Fit button does
and as the key help says; in Tern 0.9.60 the key changes nothing.
Non-modal side sheets stop above the dock so the composer stays reachable, even in a narrow pane.

Run `sh web/replay.sh` to open the synthetic Collab screen corpus in the same
inspector. The command needs Node and `cargo nextest`. It serves on loopback,
and does not start a live group. When it exits, it removes its work directory.
After `SIGKILL`, the next web tool run removes the abandoned directory.

**Collab screen comparison.** The Chromium corpus check compares visible
content and child order across 31 recordings, including open permission, plan,
and question cards. It compares eight mouse and keyboard sequences with Tern.
The final visual pass uses the same recordings.

Intentional differences:

- Web panels use solid backgrounds for readability. The web theme supplies its
  own colors, fonts, and surfaces; it does not copy Tern's glass effect.
- A non-modal side panel on a narrow web pane must leave the composer usable.
  Tern can cover it with the panel. Modal panels still block the composer.

Defects and reports from the recordings or live web view:

| Scene | Difference and follow-up |
| --- | --- |
| Conversation | Reader width and dock layout were added; the system font scale is shared with the recording inspector. Uneven gaps and heavy borders around work and decision cards; long work labels and layout jumps around collapsed previews. Chromium tests cover keeping the last line visible as the dock grows, following with selected text, and returning to the end during a stream. Live message images load from `blob:` addresses under the live page's rule. |
| Dock | Crowded status and permission rows, the task label alignment, and narrow queued text; composer growth and side-panel overlap. The task menu close path, missing Stop and Send buttons, and empty meter fills were fixed. |
| Panels | Panel, Help, and Tasks spacing and chart sizing. Notice overlap and the Spend member checkbox hitting the underlying Unread action were fixed. Spend chart values and order matched Tern after the animation settled. |
| Both themes | Low-contrast text and inconsistent colors; web icons do not all match Tern's drawings. |

Each family in `src/tsp/kinds/` gives its table of renderers, and the roles it
draws or reads give theirs, from its own file: `layout.tsx` has `col`, `row`
and the other layout kinds; `controls.tsx` has `button`, `buttons`, `list`,
`item` and `field`. Each family brings its own sheet. `index.tsx` collects the
tables and adds the sheets to every surface. Add a renderer with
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
capability. A node of a kind with no renderer, and every node in it, takes no
action; a prop no renderer lists does not stop one, as in Tern
(`fixtures/unknown-prop.jsonl`). `ViewStore.canAct` makes that decision.
`registry.json` records what collab sends, not the library's capability list.

Layout hooks and extents are based on `tern docs elements/layout` and
`tern docs protocol/surfaces` from Tern 0.9.59 (`121fc3e`). Scroll uses native
browser bars and anchoring. The `badge`, `kbd`, `icon` and `avatar` renderers
use browser fonts and web drawings. Other renderers can use `Icon({ name })`
and `Keys({ keys })` from `src/tsp/kinds/symbols.tsx` without creating a TSP node.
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
SVGs with their own styles, and SVG avatars, use the browser's isolated
image context. Images load from `blob:` addresses, which the mount revokes on
disposal. Set `img-src blob:` when embedding the view under a CSP;
`framework.html` uses the live page's image rule.

The web view does not read Tern's disk cache, open `href` or `path`, ship the
`builtin` image, or offer the zoom and annotation viewers. Live SVG does not
accept arbitrary paint expressions, external references, embedded images or
animated SVG elements; surface CSS can animate the allowed shapes. Raster
animation follows the browser rather than Tern's window clock and frame cap.
The `blobs` cache query is not advertised; this path only consumes `b` records.

The text and Markdown renderers use an incremental tokenizer and draw TSP
classes. Text fits end cuts and line clamps with browser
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
On a `section` with `chatPart: "thought"`, `author` is optional display text
(for example `"@cedar"`). Its `md` child contains the thought without that label.
The ANSI view handles SGR, carriage returns, backspace, tabs, erase-line and
OSC 8 labels. It does not run a terminal, open links, implement terminal cell
selection or execute cursor commands. It uses CSS wrapping at pane width and
counts code points for an explicit `cols` cap, so wide glyphs can wrap differently.
See [chat roles](src/tsp/kinds/chat.md) and [work cards](src/tsp/kinds/work.md) for the
behavior and limits of the agent renderers.

This entry does not emulate terminal scrollback, `adopt`, or the terminal's
screen-buffer stacking policy.

### Keys, `editor` and `input`

`editor.tsx` draws `editor` and `input`; `fields.ts` takes the keys. The
program owns the text: nothing typed changes a field until a frame does. As
in Tern (`tern docs protocol/input`), keys go to the program whichever field
has the focus, even none, as a `k` message whose `data` holds the bytes Tern
writes to the pty: kitty keys with flag 1 and bracketed paste. Pass `keys: {
kitty: false, paste: false }` for legacy xterm bytes. Write `data` to the
program's input unchanged. Pasted and IME text loses ESC and the other C0 and
C1 controls except tab and line breaks, so a paste cannot end itself or forge
an event. `fixtures/keys.jsonl` holds the bytes; a web test checks the
encoder against it, and a Rust test reads each with the SDK.

Each surface has a hidden text area that holds the keys. A press anywhere on
the surface gives it the keys, unless the press selected page text. A
`focus` op moves the live caret and puts the text area at it, so the IME
composes there. It takes the keys only when nothing else on the page has
them. A click in an editable field that is not the focus sends `focus`.
The text area is also the field a screen reader finds. It takes the focused
field's name, placeholder, line mode and read-only state, and its description
is the field's drawn text; a secret gives no description. The drawn field then
drops its `textbox` role, so the reader finds the field only once. Without a
focused field the text area is named `Program keys`. While a secret is focused,
a hidden password input takes the keys in place of the text area, because a
text area shows its value, IME text in composition too, in the accessibility
tree. A password input shows dots. A readonly input takes the password input
too, and draws its IME text as dots: its program draws its text and may mask
it, as collab does an API key. An open picker with a search names the key
box as its search until it closes. Both browser tests turn on
Chromium's accessibility tree and fail on any warning or error the page logs.

The program's last `hello` lists the features: with `edit`, a field without
`mode` and not `readonly` gets native editing, Tern's selection, keys and
caret moves as `edit` events. `len` counts the text after the edits sent
since the program last drew the field. With `undo`, Ctrl+Z (⌘Z) sends
`undo`, and ⇧⌘Z the key Ctrl+Shift+Z: Tern has no redo event. `send(sf, id, text)` sends `send` to a `sendable` field of a program
with `send`. Ctrl is the primary modifier, and ⌘ on a Mac. Ctrl+C or ⌘C
copies a page selection in the browser; a paste goes only as a paste. The
browser keeps Ctrl+W, Ctrl+T, Ctrl+N and Ctrl+Tab, so the program never
gets them.

A field draws the frame's text with the inputs that the frame does not have
yet: letters, Backspace, ←, →, a short paste, an `edit` and a send.
`typed.ts` holds the rules. Each input has a number, `typed` in `send`'s
message. The program writes the number of the last input it took as `typed`
on the `dock` region, or on `main` in a view with no dock, also when the
input changed nothing. `terminalInput` puts a numbered input between a
`typing` and a `typed` event, and the program sends no frame between them.
After an input whose result only the program knows (Tab, ↑, undo, a click,
Enter on an open list, a deletion in a reference, an emoji's space) the
field waits for its frame. A program that sends no `typed` gets the same
input, and only its frames are drawn. `node tests/web-delay.mjs EXE` types
through a slow link and on a slow page and counts wrong draws and sends.

A secret draws a • per UTF-16 unit, its text never enters the DOM or the text area, and
copying its selection copies dots. `framework.html` logs `k` and an edit's
text as their lengths only.

Not done yet, with the reason:

- `lang` highlighting and `highlight`: the field gets `.code`, but the editor
  does not use the code kinds' highlighter (`src/tsp/content/highlight.tsx`).
- `typeahead`, `hold` and paste mode 5522: collab does not use them, and the
  hello reply does not list `hold`.
- `decor` `blob`: image blobs wait for the binary `b` message path.
- A picker's `anchor.query`, `.elides`: that comes with the picker task.
- The secret eye is kept per node id, not per `key` among siblings.
- ↑/↓ keep no column goal over a run of moves; each starts at the caret's x.
- Touch: the field's hold menu and touch caret moves.

### `el`

`el.tsx` draws `el` as `tern docs elements/el` describes it: only the
documented tags, `attrs` from the allowlist (`data-*`, `aria-*`, `role`,
`colspan`, `rowspan`) without the names Tern owns, and the program's classes
without `sf`, `sf-*`, `cb` and `cb-*`. `text` is a text node before the children. A `form`
is a `div` and an `el` `button` has `type="button"`, so nothing submits. An
unknown tag, or an `input` that is not a checkbox or radio, draws as a `div`
and sends `error` (`unknown el tag …`) once per version of the node.

`form.ts` keeps the checkboxes and radios the user flipped, by `key` under
the parent, else by id. A control is a `span` that never takes the focus. A
click flips it; a click elsewhere in a `label` flips the label's first
control; a disabled control never flips; a surface that does not listen
keeps them as drawn. A radio unchecks the same-named radios of its nearest
form, not of a form inside it, or outside every form those outside every
form. A `checked` other than the one last drawn wins over a flip, and a radio
the program checks drops its group's flips. `change`, and `action`, `select`
and `activate` from inside a form, carry the form's `values`.
`events/el.gestures` replays Tern's recorded clicks in jsdom and Chromium.

Not done yet, with the reason: an `el` takes only the common `click`
action, as every kind without its own handler does. `dblclick`, `menu`,
`mods` and `hovercard` belong to the common props and wait for them.

### Tray

`tray.tsx` draws a `col` with role `collab.view.tray` as `tern docs protocol/surfaces`
describes the tray, with `tray.css` adapted from Tern's own sheet. Its
`trayRoles` table lists the props of each tray role. Every action goes on the tray node, as in Tern:

- A click peeks a card, or closes the peek it shows; a click on a
  `look:false` card, or with no room for the peek, opens it. A double-click
  opens.
- A right-click opens Tern's menu for the card; `readonly` leaves Open.
  Kill asks again on the card and sends `tray.kill` only on a second press
  within 3 s.
- The cards come in 250 ms after `quiet` clears and fold to dots about 1 s
  after it is set, never while the pointer, a menu or the keyboard is in the tray.
- A short pane steps from cards to one row to dots, so the transcript keeps
  200 px. Tern 0.9.59 keeps an open peek and drops the cards there; the web
  follows the doc.
- While `collab.view.composer.focus` views a card's member, that card is marked,
  the header hides unless it has a crumb, and MAIN sends the header's exit
  action.

`fixtures/kinds/events/tray.gestures` replays Tern's clicks and menu picks in
jsdom and Chromium. The `tray-keyboard` recording checks the composer key path:
←← enters the tray on a blank draft, arrow keys move between MAIN,
cards and finished rows, and Escape closes the peek. The selection ring is
only visible while the tray has the keyboard.

Not done yet, with the reason:
- The dots draw in the tray's place: the web has no status row.
- No phone chip (`agents.open`): the web has no phone front end.
- The lane has no hover tip or scrub yet.
- Card times show once the `elapsed` kind lands.

### Work Tape

`tape.tsx` draws a `col` with role `collab.view.tape` as the Tape section of
`tern docs protocol/surfaces` describes it, laid out like Tern's, with
`tape.css` adapted from Tern's sheet. Its lanes, spans and commands are data:
the view reads them and redraws when any of them changes. The hello reply
lists the `tray` feature, so collab sends the web its tray and its Tape.

- The cursor rides the live edge until the user moves it: ←/→ by 30 s, Home
  to the start, End or Follow live back to the edge, or a press or drag on a
  track. ↑/↓ choose a lane. While the Tape shows it takes every key, as Tern
  does: `fields.ts` asks it first (`store.tape`).
- The inspector shows the selected lane's span at the cursor, else the last
  one that ended before it, with its door.
- What the user does arrives on the tape node, as in Tern: ⏎,
  a double click on a lane's name, Open and an agent's or job's door send
  `tray.thread` then `fleet.tape=off`; Esc and Back send `fleet.tape=off`;
  Retry on a failed lane sends `tray.retry`.

`events/tape.gestures` replays Tern's recorded keys and clicks in jsdom and
Chromium.

Not done yet, with the reason:
- Zoom, pan, step to step, focus, fit, the overview strip, the span
  categories and the Steps list (with a step's commands): the Tape shows only
  what works.
- A file door opens nothing: the browser cannot open the pane's files.

Renderers can call `useNodeValue(id, select)` at the top of their component to
read another node on the same surface. Return a primitive or a stable reference.
For example, a row can read whether its parent's `selected` value matches the
row's ID. Unchanged results do not redraw the row.

Each surface has separate sheets, a shadow root and zero-specificity selector
prefixes. Constructable stylesheets parse the CSS off the document. The library
drops external resource functions, fixed or indirect positioning and unsupported
at-rules, and rewrites literal animation names owned by the sheet. A sheet
names Tern's classes and variables (`.sf-*`, `.pk-*`, `--sf-*`); the library
maps them to its own (`.cb-*`, `.cb-picker-*`, `--cb-*`) in selectors, custom
property names and `var()` values, not in strings. Programs
should use literal animation names rather than pass private names through custom
properties. The demo also blocks subresource loads and form submission with a
CSP; a consumer should set its own equivalent policy.

Run `sh web/check.sh` for the unit tests and build. Run the CSS and layout checks
in Chromium with a Vite server in the same process:

```sh
web/browser.sh
```

Use `web/browser.sh NAME` to run only one group of checks:
`styles` (scope, safety, palette and motion), `layout` (Reader, dock, panels
and scrolling), `input` (terminal flow, keys, editing and IME), `recordings`
(the demo, SDK corpus, kind captures, Tern gestures and image preview), or
`files` (project file controls). The full run shares one Chromium session
and reports which families passed or failed at the end. The runner selects
the newest usable Chromium in the local Playwright cache, unless you set
`CHROMIUM`. It retries without the sandbox only if sandbox startup fails
and `CHROMIUM_NO_SANDBOX` is unset.
The runner exports the SDK corpus when its inputs change and reuses it
otherwise. Pass an output directory to keep captures. Put `NAME` or `--family NAME` before the
optional address and capture arguments. Use `recordings` to capture the
corpus or specific kinds, and `styles` with `PALETTE_SHOTS=1`.

Run the dock checks when you change the dock, member tray, or composer layout
or styles. This family runs the same checks in WebKit, Firefox, and Chromium:

```sh
sh web/browser.sh --family webkit
```

The driver uses the existing Playwright browser cache (`~/.cache/ms-playwright`
on Linux) and never downloads a browser during a check. If WebKit or Firefox
is missing, run `npx -y playwright@1.66.1 install webkit firefox` once.
Pass `. /path/to/shots` after `webkit` to save captures without a corpus.
The default Chromium run does not include this family.

To check Window Controls Overlay, run `xvfb-run -a -s '-screen 0 1440x900x24'
sh web/today.sh /tmp/titlebar --titlebar` on Linux with `xdotool` and `ffmpeg`.
The check installs the app in a temporary Chromium profile. It clicks Chromium's
own title-bar toggle and captures both themes, including the native buttons.
Set `TITLEBAR_TOGGLE_INSET` if your Chromium places the toggle at a different
distance from the window's right edge. The 390 px left and right layouts use
emulated geometry; they do not test macOS or Windows window managers. The
check verifies the drag regions, not physical window movement. To compare the
off state with a pre-overlay build, serve that build with Vite and set
`TITLEBAR_BASELINE_URL` to its loopback address.
To capture dialogs on a build with Window Controls Overlay but without the
dialog inset, serve that build with Vite and set `TITLEBAR_MODAL_BASELINE_URL`
to its loopback address. This also compares dialog rectangles with the overlay
off and in a browser tab.

On Linux, run `node tests/web-lifecycle.mjs /path/to/collab` with the same
`CHROMIUM` setting to check process and workspace cleanup after `SIGKILL`.

To use a server you already manage, pass its `http://127.0.0.1:PORT` address first.
The same run draws each kind fixture that has a gesture file in
`fixtures/kinds/events/`, makes those gestures with the real mouse, keyboard
and IME, and checks that the web sends the events and key bytes Tern sent for
them.

Pass the exported SDK corpus directory and an existing output directory after
the optional address. Relative paths start in the directory where you run the
command. The check rejects unsupported kinds in all frames. It compares drawn
text, button labels and child order with the replayed tree. It captures every
final view, plus the open permission, question and plan frames from Paper Kite.
Eight scenes also get wide and 360-pixel captures in both themes. The browser
replays `fixtures/corpus-gestures.json` for those scenes and compares the result
with events recorded in Tern 0.9.60 (`ce4a63c`).

Add kind names after the output directory to capture their standalone fixtures
in both themes. Pass `''` in place of the corpus to capture just those fixtures
and the independent demo. `CHROMIUM_NO_SANDBOX=1` is for a test container where
the browser sandbox cannot start.

Set `READER_SHOTS=1` to capture inline conversation and permission recordings
in Reader at 360 and 1100 pixels in both themes instead of checking the corpus.
