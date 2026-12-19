#!/bin/sh
# Record the current browser scene, with optional toolbar, panel or avatar captures.
set -eu
usage() { echo 'Usage: sh web/today.sh SCREENSHOT_DIRECTORY [--rail|--panels|--avatars]' >&2; exit 2; }
case "$#:${2:-}" in 1:|2:--rail|2:--panels|2:--avatars) ;; *) usage ;; esac
shots=$1
shift
case $shots in /*) ;; *) shots=$PWD/$shots ;; esac
cd "$(dirname "$0")/.."
fixture=$(mktemp -d "${TMPDIR:-/tmp}/collab-web-today.XXXXXXXX")
trap 'rm -rf "$fixture"' EXIT
trap 'exit 1' HUP INT TERM
scene=paper_kite_live_scene
if [ "${1:-}" = --avatars ]; then scene=paper_kite_avatar_scenes; fi
COLLAB_WEB_TODAY_DIR="$fixture" cargo nextest run --locked -E "test(=tui::tsp::web_screen::tests::$scene)"
sh web/browser.sh --family today "$fixture" "$shots" "$@"
