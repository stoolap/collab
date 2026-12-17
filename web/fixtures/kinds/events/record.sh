#!/bin/sh
# Record the events Tern sends for each gesture file here. Usage:
# record.sh [KIND...] (default: every *.gestures). KIND.gestures holds one
# `click <data-id>`, `dblclick <data-id>` or `menu <data-id>` (a right click) per
# line (or a CSS selector that starts with `.` or `[`, or an `X Y` point in the
# 1000x1000 window, whose layer starts at 11,50, for parts of a node such as a
# picker row, a backdrop or a menu row Tern draws itself:
# `click .pop>button.mi:nth-of-type(2)`), or a harness key command
# (`key <combo>`, `type <text>`, `preedit <text>`, `commit <text>`); Tern plays
# ../KIND.jsonl in an offscreen session with fresh settings, makes each gesture,
# and KIND.events gets each user event Tern sent, one JSON line each, with the
# key bytes between them as {"k": bytes}. src/tests/controls.test.tsx and
# framework-browser.mjs make the same gestures in the web.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
command -v tern >/dev/null || { echo 'record.sh: tern is required' >&2; exit 1; }
node=$(command -v node) || { echo 'record.sh: node is required' >&2; exit 1; }
[ $# -gt 0 ] || set -- $(cd "$here" && ls *.gestures | sed 's/\.gestures$//')

tmp=$(mktemp -d "${TMPDIR:-/tmp}/tern-events.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/sc" "$tmp/out" "$tmp/config" "$tmp/cache" "$tmp/state" "$tmp/data"
for kind do
  [ -f "$here/$kind.gestures" ] || { echo "record.sh: no $kind.gestures" >&2; exit 2; }
  pause=400
  # Two Left keys must arrive within 500 ms to enter the tray.
  [ "$kind" != tray-keyboard ] || pause=90
  : > "$tmp/$kind.events"
  {
    echo ready
    echo "run \"KINDS_KEYS=1 KINDS_EVENTS='$tmp/$kind.events' '$node' '$here/../play.mjs' '$here/../$kind.jsonl'\""
    echo 'wait 1500'
    while read -r gesture id; do
      # A key command, a CSS selector (from `.` or `[`) or an `X Y` point goes as it is.
      case $gesture:$id in
        click:.* | click:\[* | click:[0-9]*' '[0-9]* | dblclick:.* | dblclick:\[* | dblclick:[0-9]*' '[0-9]*) echo "$gesture $id" ;;
        click:* | dblclick:*) echo "$gesture [data-id=\"$id\"]" ;;
        menu:*) echo "click [data-id=\"$id\"] right" ;;
        *) echo "$gesture $id" ;;
      esac
      echo "wait $pause"
    done < "$here/$kind.gestures"
    echo 'wait 800'
    echo "shot $kind"
  } > "$tmp/sc/$kind.txt"
done

XDG_CONFIG_HOME=$tmp/config XDG_CACHE_HOME=$tmp/cache XDG_STATE_HOME=$tmp/state XDG_DATA_HOME=$tmp/data \
  tern shot "$tmp/sc" --out "$tmp/out" --flat --size 1000x1000 --theme light >/dev/null
for kind do cp "$tmp/$kind.events" "$here/$kind.events"; done
printf '%s: %s\n' "$(tern --version)" "$here"
