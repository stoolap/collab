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
