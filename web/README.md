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
