#!/bin/sh
# My messages in the real Tern renderer and in the terminal UI, both themes:
# the terminal's sidebar and Tern's popup with a plan, a question and a
# failure waiting, a picked row with its buttons, the Info tab, the empty
# Waiting tab, and the popup of a narrow window. Requires tern and cargo.
set -eu
cd "$(dirname "$0")/.."
bin=${1:-}
if [ -z "$bin" ]; then
    cargo build -q
    bin="${CARGO_TARGET_DIR:-target}/debug/collab"
fi
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
out=${OUT:-$tmp}
export TERN_CONFIG_DIR="$tmp/config" TERN_DAEMON_SOCKET="$tmp/daemon.sock"
export XDG_STATE_HOME="$tmp/state" XDG_CACHE_HOME="$tmp/cache"
for front in tern terminal; do
    # Tern's scene posts a desktop notice over the popup's head; Tern has
    # My messages as a popup
    env="" dismiss="hover .tn-nd-card
click .tn-nd-x"
    [ "$front" = terminal ] && env="COLLAB_TSP=0 " dismiss=""
    for scene in inbox inbox-picked inbox-info inbox-empty inbox-narrow; do
        size=1400x800
        [ "$scene" = inbox-narrow ] && size=900x700
        # the narrow scene opens the popup itself
        open=""
        # a click on the composer's "3 waiting" seg (Tern keeps Ctrl+P)
        [ "$front" = tern ] && [ "$scene" != inbox-narrow ] && open="click 490 747"
        cat > "$tmp/$front-$scene.txt" <<EOF
ready
run "$env'$bin' screen $scene --live"
wait 2500
$dismiss
$open
wait 500
shot $front-$scene
EOF
        for theme in dark light; do
            mkdir -p "$out/$theme"
            tern shot "$tmp/$front-$scene.txt" --out "$out/$theme" --size "$size" --scale 1 --theme "$theme"
        done
    done
done
echo "$out"
