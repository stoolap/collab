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
each in the light and the dark theme, at 1200×700 (the scenes as they are)
and on the phone, 390×844 with `phone on`. The phone shoots
`tern-check/NAME.txt`: the desktop scenes click places and press keys
that the phone does not have, so each phone scene clicks by selector.
62 shots in all.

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

**What is left after the masks**, measured against the 0.9.56 baseline
(commit ddf32d7e) with 5 more independent rounds of the same commit and
Tern, 5 samples of each of the 62 shots:

- 61 shots: largest patch 179 px (`desktop/members/bar`); most stay at
  134–179 px, the clock, which was in another minute than the record.
  Without the masks the largest is 13505 px
  (`desktop/inbox/reply-keyboard-open-dark`).
- `phone/inbox/list-dark` is not stable: 676 px in 4 of 5 rounds. The
  rows' text is dimmer than in the baseline, as if shot during a fade.
  All 3 record rounds had the brighter text, so no mask covers it, and a
  check on the same Tern fails there. It is the one shot over 400.

So 400 lies between the noise left (179) and the smallest change caught
(431). The margin above is small: a 2 px move is caught, a 1 px move is
not.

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
  Desktop `inbox` is not stable: it failed in 5 of 16 runs (its hover on
  `.tn-nd-card` or `.sf-overlay .sf-item` found nothing), once twice in a
  row, which stops the command. In the 5 measured rounds it failed once
  in 3 of them, and passed on its second try each time.

Exit status: 0 all match, 1 a shot differs, 2 an error.

## Known limits

- **A changed word or a 1 px move is not caught.** One letter changed
  14 px, a 1 px move 138 px: less than a clock's patch. The check is for
  layout, colour and what is shown, which is what a Tern update changes.
- **The clock cannot stand still.** The stream shows the time of day, the
  elapsed time and Tape's progress. Without `faketime` (not installed) they
  change between runs.
- **A change inside a noise cell is not seen.** Notifications and scroll
  cover large parts of the My messages shots.
- **Cost.** `record` took 1055 s (debug build, then 3 rounds); its
  temporary directory peaked at 2.7 GB and is removed at the end. The 5
  measured rounds took 1851 s with a 43 s build, so one round is about
  360 s: a `check` is about 400 s, with the same 2.7 GB peak.
- With the same Tern version, the check measures only how stable the shots
  are; it says so.
- **One run at a time.** The shots show the scene's repository,
  `/tmp/tern-check-repo`, so its path is the same in every run. A second run
  while one is going finds it there and stops.

## Its test

`sh tests/shots/tern-check-test.sh` needs `ffmpeg`, `git` and Python 3, no
Tern and no build. `TERN_CHECK_SHOTS` gives it made PNGs in place of shots.
