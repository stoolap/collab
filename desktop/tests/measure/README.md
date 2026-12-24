# Desktop release measurements

Run from the repository root. Use matching fixtures and commands. Record each revision and package digest.
Use a new output directory. Do not commit packages, screenshots or raw results.

## Web appearance on Ultra

Create `CORPUS` and `LIVE` outside the repository. Build inputs on cores 8–23. Measure on CPU 6.

```sh
COLLAB_WEB_SCREENS_DIR="$CORPUS" COLLAB_WEB_TODAY_DIR="$LIVE" taskset -c 8-23 cargo nextest run --locked -E 'test(sdk_web_screen_corpus) | test(paper_kite_)'
collab lock cpu6 -- taskset -c 6 sh desktop/tests/measure/linux/run.sh audit "$REV" "$CORPUS" "$LIVE" "$OUT"
node desktop/tests/measure/linux/render.mjs "$OUT"
collab lock cpu6 -- taskset -c 6 sh desktop/tests/measure/linux/run.sh capture "$REV" "$CORPUS" "$LIVE" "$CAPTURES"
node desktop/tests/measure/linux/sheets.mjs "$CAPTURES"
```

Audit writes `inventory.json` and `captures/measure-{light,dark}.json`.
Capture writes PNG files, `web-index.json` and `web-gaps.json`.

## Linux package

```sh
collab lock cpu6 -- taskset -c 6 sh desktop/tests/measure/linux/package.sh "$EXTRACTED_PACKAGE" after frames "$OUT"
```

`frames` writes `frames.raw` and `frames.log`. `cpu` writes PSS and 60-second idle and stream results.
Set `OPENBOX_ROOT` to the extracted Openbox package only if Openbox is not installed.
For `foreground`, `sweep`, `drag` or `ui`, set `TRIAL_WEB_CLI` to the absolute path of a CLI with embedded Web assets.

## macOS package

```sh
collab lock mac -- sh desktop/tests/measure/mac/run.sh "$APP_TGZ" "$OUT" window after
```

`window` writes Projects and project PNGs; `cpu before|after` writes memory and CPU; `cycles after` writes frames and drafts.
For `cycles` set `TRIAL_WEB_CLI` to a macOS CLI with embedded Web assets.

## Windows package

Extract `collab-desktop.exe`, `bin/collab.exe` and `notice-icon.png` from the unsigned NSIS package into `app/`.
Archive that directory as `APP.tgz`. Windows needs Node.js and Git on `PATH`; do not install the trial.

```sh
collab lock win -- sh desktop/tests/measure/windows/run.sh "$APP" "$OUT" after shot
```

`shot` captures Projects and a fixture project. Run `cpu` with `before` and `after` in separate locked runs.
It records private working set and seven samples over 60 seconds each for idle and background stream.
`cycles` records 200 tab presses. `cold` records two returns to Alpha; `cold-settled` waits six seconds before the first.
These modes write `evidence/drafts.json` with whole drafts and input timing, not paint or page focus.

Windows needs 180 seconds without input, an unlocked desktop and the display on. Do not close another app, change settings or force foreground.
The desktop must be in front. If nothing is in front, no app may have a window on the screen.
The launcher removes its trial; the account package lock stays. Read `evidence/session.txt` or `session-error.txt` for stops.

## Checks

`sh desktop/check.sh` checks JavaScript, shell and Python syntax for the harnesses.
Linux does not check Swift or PowerShell syntax. Package runs need their platform.
