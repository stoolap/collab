#!/bin/sh
# Record the current browser scene or one of its focused captures.
set -eu
usage() { echo 'Usage: sh web/today.sh SCREENSHOT_DIRECTORY [--rail|--panels|--avatars|--member-bar|--titlebar|--activity|--surfaces|--queue|--usage|--focus|--poll|--shell-result|--external]' >&2; exit 2; }
case "$#:${2:-}" in 1:|2:--rail|2:--panels|2:--avatars|2:--member-bar|2:--titlebar|2:--activity|2:--surfaces|2:--queue|2:--usage|2:--focus|2:--poll|2:--shell-result|2:--external) ;; *) usage ;; esac
shots=$1
shift
case $shots in /*) ;; *) shots=$PWD/$shots ;; esac
cd "$(dirname "$0")/.."
fixture=$(mktemp -d "${TMPDIR:-/tmp}/collab-web-today.XXXXXXXX")
trap 'rm -rf "$fixture"' EXIT
trap 'exit 1' HUP INT TERM
scene=paper_kite_live_scene
if [ "${1:-}" = --avatars ]; then scene=paper_kite_avatar_scenes; fi
case "${1:-}" in
  --member-bar|--titlebar|--focus|--surfaces) scene=paper_kite_member_bar_scenes ;;
  --activity) scene=paper_kite_stream_activity_scenes ;;
  --queue) scene=queued::paper_kite_queued_scene ;;
  --usage) scene=usage::paper_kite_usage_chart_scene ;;
  --poll) scene=poll::paper_kite_poll_scenes ;;
  --shell-result) scene=paper_kite_shell_result_scenes ;;
  --external) scene=external::external_message_scenes ;;
esac
prefix=app::tsp::web_screen::tests::
filter="test(=$prefix$scene)"
case "${1:-}" in
  --activity|--surfaces) filter="$filter | test(=${prefix}paper_kite_background_detail_scenes)" ;;
  --usage) filter="$filter | test(=${prefix}usage::paper_kite_usage_tabs_scene) | test(=${prefix}usage::paper_kite_member_day_scene)" ;;
  --external) filter="$filter | test(=${prefix}external::outside_message_scenes)" ;;
esac
if [ "${1:-}" = --activity ]; then
  filter="$filter | test(=${prefix}background_rows_name_the_member_of_each_shell_and_subagent)"
fi
COLLAB_WEB_TODAY_DIR="$fixture" cargo nextest run --locked -E "$filter"
sh web/browser.sh --family today "$fixture" "$shots" "$@"
