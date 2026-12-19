#!/bin/sh
# Record the current browser scene and capture it in both themes.
set -eu
[ "$#" -eq 1 ] || { echo 'Usage: sh web/today.sh SCREENSHOT_DIRECTORY' >&2; exit 2; }
shots=$1
case $shots in /*) ;; *) shots=$PWD/$shots ;; esac
cd "$(dirname "$0")/.."
fixture=$(mktemp -d "${TMPDIR:-/tmp}/collab-web-today.XXXXXXXX")
trap 'rm -rf "$fixture"' EXIT
trap 'exit 1' HUP INT TERM
COLLAB_WEB_TODAY_DIR="$fixture" cargo nextest run --locked -E 'test(=tui::tsp::web_screen::tests::paper_kite_live_scene)'
sh web/browser.sh --family today "$fixture" "$shots"
