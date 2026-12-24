# Shot pitfalls

Known traps of `tests/shots/run.sh` and observed behavior of Tern 0.9.54.
Each item says what happens and how to avoid it.
"Not verified" marks an item that only one member saw once.
Before a Tern update, see `TERN-CHECK.md`.

## Scenes

- **A PNG does not mean the Tern scene passed.** After a Tern scene, the
  runner checks its `collab.log`. It prints the scene name and fails on a
  Tern protocol or stylesheet error, even if Tern wrote the PNG. No scene
  is exempt.
- **A scene must not leave a process or wait without a limit.** Use
  `shot_deadline` and `shot_tick` from `wait.sh` for readiness polls.
  Start scene helpers through `run.sh` so they stop with their pane.
- **A terminal shot after the split closes is blank.** With `UI=terminal`,
  take the shot while the split pane is still open: `split down`,
  `run "sleep N" done`, then `shot NAME`. Type into collab before the
  split. See `mergehookterm.txt` and `thinkingticksterm.txt`.
- **`settle` and `wait` do not let real time pass.** They advance only the
  app's time. To let real time pass (a timer, a hook that sleeps), use
  `run "sleep N" done` in a split. Each `run … done` gives up after about
  20 s, so chain several short sleeps for a long wait.
- **The person's review from `mcp.sh` does not reach the scene.** Type
  `/review N ok <note>` in the composer and press Return. The Approve
  button does not fill in the note. See `noticerail.txt`.
- **A member that leaves the scene gives its task back.** The task opens
  again. Keep the member with `STAY=N sh "$SHOTS/mcp.sh" …`, N in seconds,
  longer than the scene. See `noticerail.sh`.
- **A narrow window is not the phone view.** In the scene, write
  `size 390 844`, then `phone on`. This opens Tern's phone shell and the
  `tn-phone tn-touch` classes. A rule under `html:not(.tn-phone)` in
  collab's style layer did not match even on the desktop; use the component's own
  class (`.sf-picker.ph`).
- **A simulated touch does not open every button.** The open poll did not
  open on a simulated touch, but it opened on a mouse click. Check touch
  behavior on a real phone and say so in the done note. (Not verified on a
  phone.)
- **A restart after a merge stops a shot that runs in the background.**
  Run long shots when no merge is due, or take them again. A merge in a
  scene can restart collab in the middle of the shot.

## Before and after

- **Build main apart from your branch.** Use `git archive` of main, or
  collab's main copy, with its own `CARGO_TARGET_DIR` under `/tmp`. Pass
  that build with `COLLAB=<path>`. Each debug build takes about 3 min.
- **Remove your `/tmp` builds and shots when the task merges.** Builds
  under `/tmp` filled 24 GB and more. Keep only what an open task still
  needs.
- **Use `compare.sh` for one review image.** It puts two scenes in a row
  and labels each one with its file name.

## Tern 0.9.54

- **A fitted text node can clip its ellipsis next to a fixed button.**
  In Plan approval, use CSS `text-overflow: ellipsis` on the shrinkable title
  instead of fitting its text with the `truncate` prop.
- **Tape knows only the span states `run`, `ok` and `err`.** It does not
  know `cancelled`: the span stays `running` in the detail. Each `err`
  also counts in Tape's own failure count: one real failure showed as
  "3 steps · 2 failed". Send `ok` with a label (` · interrupted`) for a cut
  step.
- **A span with `t1` not after `t0` is open.** Tape draws it to "now", for
  example "→ now · 1h 00m". A closed point needs `t1 = t0 + 1 ms`; the
  detail then shows `0.0s`.
- **A tool card knows `cancelled`.** The card stops and shows it. Only
  Tape does not.
- **A folded step is hidden.** Tern draws a separate `.sf-work-line`
  before it instead. A style on the step does not reach that line.
- **A node's `role` goes to CSS as `data-role`.** It does not color the
  icon.
- **Field names come from the binary.** Tern's node notes are not in a
  document. `strings` on the Tern binary shows them.
