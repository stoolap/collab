#!/bin/sh
# Exercise the real Tern renderer. Requires tern, cargo-nextest and jq.
set -eu
cd "$(dirname "$0")/.."
bin=${1:-$(cargo nextest list --locked --lib --list-type binaries-only --message-format json | jq -er '."rust-binaries"[]."binary-path"')}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
out=${OUT:-$tmp}
export TERN_CONFIG_DIR="$tmp/config" TERN_DAEMON_SOCKET="$tmp/daemon.sock"
export XDG_STATE_HOME="$tmp/state" XDG_CACHE_HOME="$tmp/cache"
cat > "$tmp/message-copy.txt" <<EOF
ready
run "COPY_INBOX=1 '$bin' --quiet --ignored --exact app::tsp::tests::stream_actions::message_copy_fixture"
wait 1000
shot idle
move 125 176
wait 220
shot hover
click 210 182
motion-at 100
shot copied
EOF
tern shot "$tmp/message-copy.txt" --out "$out" --size 1000x650 --scale 1 --theme dark
clip_opacity() {
    jq -er --arg opacity "$2" 'any(.elements[];
        (.path | contains(".sf-overlay")) and (.path | endswith(".sf-msg-acts")) and .visible and .opacity == $opacity
    )' "$out/message-copy/$1-dark.layout.json"
}
clip_opacity idle 0
clip_opacity hover 1
jq -e 'any(.elements[]; (.path | endswith(".tv-copied.a.on.over")) and .visible)' "$out/message-copy/copied-dark.layout.json"
