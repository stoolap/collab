#!/bin/sh
# Exercise the cache without network access or the user's dependency cache.
set -eu
source=$(cd "$(dirname "$0")" && pwd)/deps.sh
tmp=$(mktemp -d /tmp/collab-deps-test.XXXXXXXX)
suffix=$(basename "$tmp")
cache=/tmp/collab-web-deps-$suffix
# Real users have a numeric uid. Use a private cache with the same layout.
id() { printf '%s\n' "$suffix"; }
jobs=
perl -e 'sleep 20; kill "TERM", $ARGV[0]' "$$" & watchdog=$!
trap 'for pid in $watchdog $jobs; do kill -KILL "$pid" 2>/dev/null || :; done; wait; rm -rf "$tmp" "$cache"' EXIT
trap 'exit 1' HUP INT TERM

await() {
    n=0
    while [ "$n" -lt 100 ]; do
        [ ! -e "$1" ] || return 0
        sleep 0.05
        n=$((n + 1))
    done
    echo "Timed out waiting for $1" >&2
    return 1
}

npm() {
    printf '%s\n' "$manifest" >> "$tmp/installed"
    mkdir node_modules
    if [ -e "$tmp/fail" ]; then
        rm "$tmp/fail"
        touch node_modules/partial
        return 1
    fi
    if [ "$manifest" = a ]; then
        await "$tmp/install-go"
    fi
    touch node_modules/complete
}

rm() {
    if [ "${interrupt_prune-}" = 1 ] && [ "$#" -eq 2 ] && [ -d "$2/node_modules" ]; then
        command rm -f "$2/node_modules/complete"
        touch "$tmp/interrupted"
        return 130
    fi
    command rm "$@"
}

worker() {
    manifest=$1
    marker=$2
    cd "$tmp/$manifest"
    . "$source"
    test -f node_modules/complete
    test ! -e node_modules/partial
    printf '%s\n' "$deps" > "$tmp/$marker"
    if [ "$#" -eq 3 ]; then
        IFS= read -r ignored < "$tmp/$3"
    fi
}

check() {
    worker "$@" & child=$!
    jobs="$jobs $child"
    wait "$child"
    jobs=${jobs% *}
}

tools=${source%/*}/tools
for manifest in a b c d; do
    mkdir -p "$tmp/$manifest/src" "$tmp/$manifest/tools"
    cp "$tools/check-node.mjs" "$tools/prune-runs.pl" "$tmp/$manifest/tools/"
    touch "$tmp/$manifest/index.html" "$tmp/$manifest/tsconfig.json" "$tmp/$manifest/vite.config.ts"
    printf '{}\n' > "$tmp/$manifest/package.json"
    printf '%s\n' "$manifest" > "$tmp/$manifest/package-lock.json"
done

mkfifo "$tmp/stop"
worker a first stop & first=$!
worker a second & second=$!
jobs="$first $second"
await "$tmp/installed"
check b b-ready
test ! -e "$tmp/first"
touch "$tmp/install-go"
await "$tmp/first"
wait "$second"
jobs=$first
test "$(grep -c '^a$' "$tmp/installed")" -eq 1

# The first reader remains active even when its key falls out of the retained set.
old=$(cat "$tmp/first")
touch -t 200001010000 "$old"
check c c-ready
touch "$tmp/fail"
worker d failed & failed=$!
jobs="$first $failed"
if wait "$failed"; then
    echo 'A failed dependency install was reused.' >&2
    exit 1
fi
jobs=$first
check d d-ready
test -f "$old/node_modules/complete"
check b reused
test "$(grep -c '^b$' "$tmp/installed")" -eq 1

# Killing a reader releases the lock. The next run can prune its old key.
kill -KILL "$first"
wait "$first" 2>/dev/null || :
interrupt_prune=1 worker d interrupted-run & interrupted=$!
jobs=$interrupted
if wait "$interrupted"; then
    echo 'Expected pruning to be interrupted.' >&2
    exit 1
fi
jobs=
test -f "$tmp/interrupted"
test ! -e "$old"
test -f "$cache/locks/${old##*/}"
check a recovered
test "$(grep -c '^a$' "$tmp/installed")" -eq 2
echo 'Web dependency cache: parallel readers, one install per key, install recovery and interrupted eviction.'
