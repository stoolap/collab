#!/bin/sh
# The project check card is open over a draft of the person's own. A click in
# its command gives the command the keys: what is typed goes there and the
# draft stays. A click in the main editor takes the keys back (#27492).
# Requires tern, cargo-nextest and jq.
set -eu
cd "$(dirname "$0")/.."
bin=${1:-$(cargo nextest list --locked --lib --list-type binaries-only --message-format json | jq -er '."rust-binaries"[]."binary-path"')}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
out=${OUT:-$tmp}
export TERN_CONFIG_DIR="$tmp/config" TERN_DAEMON_SOCKET="$tmp/daemon.sock"
export XDG_STATE_HOME="$tmp/state" XDG_CACHE_HOME="$tmp/cache"
command=".sf-dock .sf-col.gap-sm > .sf-editor"
main=".sf-dock .sf-tray-low > .sf-editor"
cat > "$tmp/check-field.txt" <<EOF
ready
run "'$bin' --quiet --ignored --exact app::tsp::session_tests::check_field_fixture"
wait 2500
shot open
click $command
wait 300
type "cargo nextest run"
wait 1500
shot typed
click $main
wait 300
type "!"
wait 1000
shot back
EOF
tern shot "$tmp/check-field.txt" --out "$out" --size 1000x650 --scale 1 --theme both
# The layout has no text: the focused field, and where each caret stands
# (every field draws one; the layout marks an unfocused one not visible),
# tell where the keys went.
command_re='sf-col\.gap-sm>div\.sf\.sf-editor[^>]*'
main_re='sf-tray-low>div\.sf\.sf-editor[^>]*'
focused() { jq -e --arg want "$2\\.focused[^>]*\$" 'any(.elements[]; .visible and (.path | test($want)))' "$1" >/dev/null; }
caret() { jq -r --arg want "$2>div\\.sf-ed-scroll>div\\.sf-ed-text>span\\.sf-caret\$" '[.elements[] | select(.path | test($want))][0].rect[0]' "$1"; }
moved() { jq -en "$1 > $2 + $3" >/dev/null; }
dir="$out/check-field"
for theme in "" -dark; do
    open="$dir/open$theme.layout.json" typed="$dir/typed$theme.layout.json" back="$dir/back$theme.layout.json"
    focused "$open" "$main_re"
    # the command got the keys and what was typed; the draft did not move
    focused "$typed" "$command_re"
    moved "$(caret "$typed" "$command_re")" "$(caret "$open" "$command_re")" 100
    [ "$(caret "$typed" "$main_re")" = "$(caret "$open" "$main_re")" ]
    # the main editor took them back: "!" went to the draft, not the command
    focused "$back" "$main_re"
    moved "$(caret "$back" "$main_re")" "$(caret "$typed" "$main_re")" 2
    [ "$(caret "$back" "$command_re")" = "$(caret "$typed" "$command_re")" ]
done
echo "tern-check-field: ok ($out/check-field)"
