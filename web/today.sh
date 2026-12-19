#!/bin/sh
# Record the current browser scene, with optional toolbar captures.
set -eu
usage() { echo 'Usage: sh web/today.sh SCREENSHOT_DIRECTORY [--rail]' >&2; exit 2; }
[ "$#" -eq 1 ] || { [ "$#" -eq 2 ] && [ "$2" = --rail ] || usage; }
shots=$1
shift
case $shots in /*) ;; *) shots=$PWD/$shots ;; esac
cd "$(dirname "$0")/.."
fixture=$(mktemp -d "${TMPDIR:-/tmp}/collab-web-today.XXXXXXXX")
trap 'rm -rf "$fixture"' EXIT
trap 'exit 1' HUP INT TERM
COLLAB_WEB_TODAY_DIR="$fixture" cargo nextest run --locked -E 'test(=tui::tsp::web_screen::tests::paper_kite_live_scene)'
sh web/browser.sh --family today "$fixture" "$shots" "$@"
