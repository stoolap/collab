# Roles sent by Collab

The TSP node kind and its properties still apply when a role has no style or
renderer of its own. This inventory covers `omp.*` roles in the production
Rust sources and the exported Collab SDK corpus. It excludes `collab.*` roles,
whose program styles belong in `src/app/collab.css`, except the last row: the
`collab.*` roles that have no style there and no code in the web that reads them.
`kind-fixtures.test.ts` checks that every role in `../registry.json` has a role
view, a style, code that reads it or a row here.

The initial scan found 82 roles in `src/tui` (including roles passed to helper
functions and the surface role `omp.session`). The corpus contained no
additional `omp.*` role values. `cards.rs` passes `omp.tray.call`, `omp.tray.stats`
and `omp.tray.why` through its `line` helper. A corpus export can miss nodes
such as the job hook, so the source scan and recording check are complementary.

Each suffix below is relative to the prefix in its row. A bare prefix in the
description also covers that exact role.

| Prefix | Roles and web treatment |
| --- | --- |
| `omp` | `session` is surface metadata. `app.screen` uses the full overlay's `size` and `modal` attributes. `editor` uses the composer part and tray rules. `thinking` uses the thought part. `notice.info` and `recap` use their row alignment, gap, icon and text props. |
| `omp.fleet.receipt` | The receipt, `head`, `acts`, `line` and `meta` have layout in `work.css`. `name` and `verb` are plain text within the wrapping head; they need no individual layout rule. `turn-receipt.jsonl` exercises this structure. |
| `omp.hud` | `activity`, `progress`, `status` and `todo` are rows of the dock. `jobs`, `job`, `job.dot`, `job.hook`, `job.more` and `job.time` have job list rules. `job.name` and `job.tail` use the node's grow, shrink and truncation props. |
| `omp.working`, `omp.queue` | Both roles and `working.label`, `working.sep`, `queue.count` and `queue.item` are rows of the dock. |
| `omp.shell.history` | A column keeps the person's tool card outside the work group. |
| `omp.composer` | `agent` is a label used by the focus row and as a name source for the tray. `bar`, `exit`, `extras`, `focus`, `send` and `stop` have part or renderer hooks. `to`, `to.doing` and `to.name` have target chip rules. |
| `omp.autocomplete`, `omp.select` | The suggestion sheet has a wider caret-anchored card. The inner list owns its selection, keys, and scrolling. |
| `omp.help`, `omp.overlay` | `overlay.hotkeys` holds `help.sections` next to one scrollable Help section. The section buttons form a horizontal strip in narrow windows. `overlay.tape` has tape layout rules. |
| `omp.review`, `omp.tool` | `review.diff` uses list items within a split, keeping paths at left and lines at right. `tool.file` uses an icon row with explicit gap and text truncation. `tool.read` uses the inline tool and work-fold renderers for the header and file rows. |
| `omp.tape` | Tape, `lane` and `span` use role renderers and tape styles. |
| `omp.tray` | Tray, `card` and `ev` have role renderers; `doing`, `dot`, `head`, `id`, `meta`, `model`, `name`, `out`, `peek`, `peek.head`, `peek.meta`, `peek.task`, `stats`, `tail`, `time` and `why` have CSS rules. `call`, `ev.text`, `ev.tool`, `role` and `runs` use their enclosing tray row and node text properties. |
| `omp.usage` | `activity.foot`, `legend`, `section`, `section.meta` and `stat.label` have wrapping and muted metadata rules. `section.title` is plain text in the usage header. |
| `collab` | `branch`, `context`, `inbox`, `rewind`, `setup.rows`, `step.ok`, `step.waits` and `warning` name a node for the terminal and its tests; the web draws them by their kind and props. |

The Rust role coverage test scans exact source literals and recorded role
properties. It checks for a CSS selector, a role entry in the renderer or
part map, or an exact exception with a reason. Add a recording when a role is
formed at runtime rather than written as a whole literal in Rust.
