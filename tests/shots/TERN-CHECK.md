# Tern version check

`tests/shots/tern-check.sh` shoots collab's main scenes in Tern and compares
them with a baseline recorded earlier. Use it to see what a new Tern version
changes on collab's screens before the person sees it.

## When to run it

1. **Before you update Tern**, record a baseline with the Tern you have:
   `tests/shots/tern-check.sh record`. The machine keeps one Tern binary,
   so an old version cannot be shot after the update.
2. Update Tern.
3. Run `tests/shots/tern-check.sh check`.
4. If the check passes, record the new version at once:
   `tests/shots/tern-check.sh record --replace`. The command only reminds
   you; it never writes the baseline itself.

`record` needs a clean, committed work tree: `check` builds the baseline's
commit again, so the shots differ only by Tern, not by collab. `record`
writes only an empty baseline directory. `--replace` changes only the
shots that the old `manifest.json` names. It keeps the other files in the
directory. It changes nothing, and stops, when the directory has no
manifest, when the old baseline is corrupt, or when a new shot would write
over a file that the old manifest does not name.

## What it shoots

Trust, Members, My messages (`inbox`), Branch, Ask (`collabask`) and Spend,
each in the light and the dark theme, at 1200×700 and on the phone,
390×844 with `phone on`. The phone shoots
`tern-check/NAME.txt`: the desktop scenes click places and press keys
that the phone does not have, so each phone scene clicks by selector.
60 shots in all.

- **Desktop My messages uses `tern-check/inbox-desktop.txt`.** It starts
  each theme in a fresh repository and Collab home so the dark run does
  not append another conversation to the light run's data. It waits for
  the last fixture reply before clearing Tern's attention inbox. A long
  virtual wait sometimes left the banner visible with a longer elapsed
  time; the cause of the intermittent visibility is not known. The scene
  opens the list and conversation by accessibility action, and requires
  the thread to be visible before it shoots `read`.
- **Phone My messages uses `tern-check/inbox-phone.txt`.** Each theme
  gets its own repository and Collab home. The scene waits for the last
  fixture reply, clears Tern's attention inbox, and requires a message
  inside the thread before the `read` shot. A panel and reply field alone
  do not pass this step. Older baselines still use their original scene.
- **The phone cannot open the Members window.** Its composer bar has no
  members seg, it has no tray cards, and `Control+o` did not open it. The
  phone scene shoots `/effort @ann`'s picker instead.
- **A phone composer is folded until a tap.** Each phone scene clicks
  `.sf-editor` before it types or opens a seg.
- **The phone has no key for Trust's Details.** Its scene taps the third
  button.

## Where the baseline is

`$XDG_STATE_HOME/collab/tern-check/` (`~/.local/state/collab/tern-check/`),
or the directory in `TERN_CHECK_BASELINE`. It is not in git: fonts render
differently on another machine, so a PNG from here would not match there.
A baseline is about 4 MB. `manifest.json` holds the Tern version, the
collab commit, the time, each PNG's sha256 and each shot's noise cells. A
PNG that does not match its sha256 is a corrupt baseline, an error.
An older 62-shot baseline still checks its old commit and scenes. Before
updating Tern, record the new 60-shot set explicitly with `record
--replace`, or choose a new `TERN_CHECK_BASELINE` to keep the old set.

## The measure

A pixel differs when one of its channels moves by more than 24. Differing
pixels group in 8×8 cells; touching cells are one patch.

`record` shoots every scene 3 times. The cells that differ between those
rounds, and the cells next to them, are noise: `check` leaves them out.
A shot fails when one patch of the rest has more than 400 differing pixels.

**Noise, measured** with Tern 0.9.56 at one commit, every scene shot 5
times, the largest patch of each shot against the first round:

- The clock, elapsed times and Tape: up to about 100 px a patch.
- Short commit hashes in the stream ("measured task 3 at …"): new
  commits each run; lines of them join into patches up to 2930 px.
- Tern's "@ann wrote to you" notification: there in one run, not in the
  next; up to 15355 px.
- My messages' scroll position: up to 8060 px (`phone/inbox/read-dark`).

A fixed threshold above these would miss a whole hidden pane, so the
noise cells are left out instead. In the 3-round baseline, 46 of 62 shots
have noise cells, 1024 to 12736 px each (`record` lists them).

**Changes tried** on real baseline shots, largest patch:

| Change | px | Caught |
| --- | --- | --- |
| Allow button loses its tone (`collabask`) | 1844 | yes |
| Branch preview pane blank (`branch-commit`) | 506 | yes |
| Allow button 2 px left | 431 | yes |
| Deny 1 px down | 138 | no |
| One letter of Allow gone | 14 | no |

**What is left after the masks**, measured with 6 real `check` runs
against one 0.9.56 baseline (commit 548af198), the same Tern:

| Run | Exit | Shots over 400 | Largest patch of the shots that pass |
| --- | --- | --- | --- |
| 1–3 | 1 | 7, all `desktop/inbox/*-dark` | not printed yet |
| 4 | 1 | 1 | 41 px (`desktop/collabask/collabask`) |
| 5 | 0 | 0 | 52 px (`desktop/inbox/back`) |
| 6 | 1 | 1 | 60 px (`desktop/branch/branch-closed-dark`) |

- `desktop/inbox/reply-keyboard-open-dark` failed in 5 of 6 runs, 12625
  to 14461 px: the pane shows the list of threads where the baseline
  shows the thread.
- In runs 1–3, 6 more dark inbox shots failed, 512 to 2500 px: the
  "@ann wrote to you" notification, and a card that reads "no progress
  for 20s" where the baseline, shot at 19.2 s, reads "thinking".
- `phone/inbox/list-dark`, unstable in an earlier measurement (676 px,
  dimmer row text), passed in all 6.

So the shots that fail are the inbox scene's timing, not the threshold:
the noise left in the other shots is at most 60 px, and the smallest
change caught is 431 px. A 2 px move is caught, a 1 px move is not.

**After the desktop Inbox change**, Tern 0.9.56 at commit `270c1682`
recorded all 60 shots in 1026 s. Three checks against that record took
368, 367 and 366 s. Every desktop Inbox shot matched in all three checks,
without retries. The first two checks matched all 60 shots. The third
had one false alarm: `phone/inbox/read-dark` showed the panel and reply
field, but the conversation body was empty (largest patch: 8060 px).
The largest patches among the matching shots were 94, 52 and 60 px.
The phone scene, the noise mask algorithm and the 400 px threshold did
not change.

**After the phone Inbox change**, Tern 0.9.56 at commit `ea8b7f75`
recorded all 60 shots. Phone Inbox matched in all three checks (18 of
18 shots, no retries). The checks exited 1, 0 and 0. The only diff was
the desktop dark Ask scene: a restart line replaced the welcome text
(largest patch: 3284 px); the approval card was still present.

## When it fails

- `DIFF` lines name the shot, each patch's size and place, and a diff
  image: the baseline faded, the differing pixels red. The new shot is
  beside it. Each failing check puts them in a new directory under
  `target/tern-check/` (`--out DIR` names another parent). `check` never
  deletes a file, and it refuses an `--out` inside, around or linked to the
  baseline.
  Look at each one: a Tern change that collab must answer, or one to keep?
  Record the new baseline only after that.
- `ERROR` lines mean the check has no result: a shot missing, unreadable,
  of another size, or not in the baseline. The command also stops with a
  reason when the baseline is missing or corrupt, its commit is not in the
  repository, a tool (`tern`, `ffmpeg`, `ffprobe`) is missing, or a scene
  fails twice.
- A scene that fails is shot once more, and the summary names it.
  The old desktop `inbox` failed in 5 of 16 runs (its hover on
  `.tn-nd-card` or `.sf-overlay .sf-item` found nothing), once twice in a
  row, which stops the command. In the 5 measured rounds it failed once
  in 3 of them, and passed on its second try each time; in 6 real checks
  it failed once, and passed on its second try. The check's dedicated
  desktop script no longer clicks the optional banner.

Exit status: 0 all match, 1 a shot differs, 2 an error.

## Known limits

- **Desktop My messages does not test opening by keyboard.** `Enter`
  sometimes left the list open in the headless scene. The standalone
  `tests/shots/inbox.txt` still exercises it; this version check omits
  `reply-keyboard-open` in both themes. Keyboard focus is a separate check.
- **A changed word or a 1 px move is not caught.** One letter changed
  14 px, a 1 px move 138 px: less than a clock's patch. The check is for
  layout, colour and what is shown, which is what a Tern update changes.
- **The clock cannot stand still.** The stream shows the time of day, the
  elapsed time and Tape's progress. Without `faketime` (not installed) they
  change between runs.
- **A change inside a noise cell is not seen.** Notifications and scroll
  cover large parts of the My messages shots.
- **Cost.** `record` took 1056 s (debug build, then 3 rounds); its
  temporary directory peaked at 2.7 GB and is removed at the end. A
  `check` took 383 to 385 s, a 40 s build included, and 429 s when a
  scene was shot again. Its temporary directory peaked at 2.6 GB.
- With the same Tern version, the check measures only how stable the shots
  are; it says so.
- **One run at a time.** The shots show the scene's repository,
  `/tmp/tern-check-repo`, so its path is the same in every run. A second run
  while one is going finds it there and stops.

## Its test

`sh tests/shots/tern-check-test.sh` needs `ffmpeg`, `git` and Python 3, no
Tern and no build. `TERN_CHECK_SHOTS` gives it made PNGs in place of shots.
