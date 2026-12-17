# Roles sent by Collab

The TSP node kind and its properties still apply when a role has no style or
renderer of its own. This inventory covers `omp.*` roles in the production
Rust sources and the exported Collab SDK corpus. It excludes `collab.*` roles,
whose program styles belong in `src/tui/collab.css`.

The initial scan found 82 roles in `src/tui` (including roles passed to helper
functions and the surface role `omp.session`). The corpus contained no
additional `omp.*` role values. `cards.rs` passes `omp.tray.call`, `omp.tray.stats`
and `omp.tray.why` through its `line` helper. A corpus export can miss nodes
such as the job hook, so the source scan and recording check are complementary.

Each suffix below is relative to the prefix in its row. A bare prefix in the
description also covers that exact role.

| Prefix | Roles and web treatment |
| --- | --- |
| `omp` | `session` is surface metadata. `app.screen` uses the full overlay's `size` and `modal` attributes. `editor` uses the composer part and tray rules. `thinking` uses the thought part. `notice.info` and `recap` need comparison with the notice and recap rows in Tern. |
| `omp.fleet.receipt` | The receipt, `head`, `acts`, `line` and `meta` have layout in `work.css`. `name` and `verb` are plain text within the wrapping head; they need no individual layout rule. `turn-receipt.jsonl` exercises this structure. |
| `omp.hud` | `activity`, `progress`, `status` and `todo` belong to #2087. `jobs`, `job`, `job.dot`, `job.hook`, `job.more`, `job.name`, `job.tail` and `job.time` need comparison with Tern's job list. |
| `omp.working`, `omp.queue` | Both roles and `working.label`, `working.sep`, `queue.count` and `queue.item` belong to #2087. |
| `omp.composer` | `agent`, `bar`, `exit`, `extras`, `focus`, `send` and `stop` have part or renderer hooks; check the bar's effective alignment, not only the hook. `to`, `to.doing` and `to.name` need comparison with the target row in Tern. |
| `omp.autocomplete`, `omp.select` | Check the suggestion container and the inner list from `view.rs`; the list's own selection and action behavior must stay intact. |
| `omp.hotkeys`, `omp.overlay` | `hotkeys.group` and `overlay.hotkeys` need comparison with Tern's Help layout. `overlay.tape` has tape layout rules. |
| `omp.review`, `omp.tool` | `review.diff`, `tool.file` and `tool.read` already use list, text or tool kinds. Compare their effective layout with Tern before adding rules. |
| `omp.tape` | Tape, `lane` and `span` use role renderers and tape styles. |
| `omp.tray` | Tray, `card` and `ev` have role renderers; `doing`, `dot`, `head`, `id`, `meta`, `model`, `name`, `out`, `peek`, `peek.head`, `peek.meta`, `peek.task`, `stats`, `tail`, `time` and `why` have CSS rules. `call`, `ev.text`, `ev.tool`, `role` and `runs` rely on their enclosing tray row and text properties; compare them with Tern before marking them exempt. |
| `omp.usage` | Compare `activity.foot`, `legend`, `section`, `section.meta`, `section.title` and `stat.label` with Tern's Spend sections. |
