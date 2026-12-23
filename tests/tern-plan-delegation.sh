#!/bin/sh
# The Tasks sheet's plan approval in the real Tern renderer, desktop and
# phone: Delegate, the row it leaves, a group of one, and a read failure.
# LAYOUT=1 compares long titles in both themes without clicking any button.
# A fixture opens the sheet because Tern's shot cannot press Ctrl+T.
# Requires tern, cargo-nextest and jq.
set -eu
cd "$(dirname "$0")/.."
bin=${1:-$(cargo nextest list --locked --lib --list-type binaries-only --message-format json | jq -er '."rust-binaries"[]."binary-path"')}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
out=${OUT:-$tmp}
export TERN_CONFIG_DIR="$tmp/config" TERN_DAEMON_SOCKET="$tmp/daemon.sock"
export XDG_STATE_HOME="$tmp/state" XDG_CACHE_HOME="$tmp/cache"
fixture="'$bin' --quiet --ignored --exact app::tsp::tests::task_board::plan_delegation_fixture"
if [ "${LAYOUT:-0}" = 1 ]; then
    cat > "$tmp/plan-delegation-layout.txt" <<EOF
ready
run "PLANS_LAYOUT=1 $fixture"
wait 1500
shot desktop
size 390 844
phone on
wait 800
shot phone
EOF
    for theme in dark light; do
        mkdir -p "$out/$theme"
        tern shot "$tmp/plan-delegation-layout.txt" --out "$out/$theme" --size 1200x700 --scale 1 --theme "$theme"
    done
    exit
fi
cat > "$tmp/plan-delegation.txt" <<EOF
ready
run "$fixture"
wait 1500
shot sheet
click 1145 287
# wait passes app time only: the new size draws the click's result
size 390 844
phone on
wait 800
shot phone
phone off
size 1200 700
wait 800
shot delegated
EOF
cat > "$tmp/plan-delegation-alone.txt" <<EOF
ready
run "PLANS_ALONE=1 $fixture"
wait 1500
shot alone
EOF
cat > "$tmp/plan-delegation-unread.txt" <<EOF
ready
run "PLANS_UNREAD=1 $fixture"
wait 1500
shot unread
EOF
for scene in plan-delegation plan-delegation-alone plan-delegation-unread; do
    tern shot "$tmp/$scene.txt" --out "$out" --size 1200x700 --scale 1 --theme dark
done
