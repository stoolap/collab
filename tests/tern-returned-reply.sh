#!/bin/sh
# A question to the person comes while Tern shows another tab. Back on
# collab's tab, the conversation is open and two typed letters land in its
# reply, the main editor empty (#26518). Requires tern, cargo-nextest and jq.
set -eu
cd "$(dirname "$0")/.."
bin=${1:-$(cargo nextest list --locked --lib --list-type binaries-only --message-format json | jq -er '."rust-binaries"[]."binary-path"')}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
out=${OUT:-$tmp}
export TERN_CONFIG_DIR="$tmp/config" TERN_DAEMON_SOCKET="$tmp/daemon.sock"
export XDG_STATE_HOME="$tmp/state" XDG_CACHE_HOME="$tmp/cache"
# The fixture sends the question 5 s in; the other tab holds the screen 8 s
# of real time (`wait` passes app time only).
cat > "$tmp/returned-reply.txt" <<EOF
ready
run "'$bin' --quiet --ignored --exact app::tsp::session_tests::returned_reply_fixture"
wait 1500
tab new
ready
run "sleep 8; echo slept-\$((4+4))"
expect "slept-8"
shot away
tab 1
wait 300
type ok
wait 500
shot typed
EOF
tern shot "$tmp/returned-reply.txt" --out "$out" --size 1000x650 --scale 1 --theme both
for layout in "$out/returned-reply/typed.layout.json" "$out/returned-reply/typed-dark.layout.json"; do
    jq -e 'any(.elements[]; .visible and (.path | test("sf-ov-foot>div\\.sf\\.sf-editor[^>]*\\.focused$")))' "$layout" >/dev/null
    jq -e 'any(.elements[]; .visible and (.path | test("sf-dock.*>div\\.sf\\.sf-editor\\.empty$")))' "$layout" >/dev/null
done
