#!/bin/sh
# Builds the clickable draft of the Paper Kite day and serves it on 127.0.0.1.
#   sh web/day.sh            plays web/fixtures/paper-kite.jsonl
#   sh web/day.sh --record   records the day again first (a Rust test; its build goes to
#                            /tmp/collab-web-<uid>/target unless CARGO_TARGET_DIR is set)
set -eu

record=
case "${1-}" in
    --record) record=1 ;;
    '') ;;
    *) echo 'Usage: sh web/day.sh [--record]' >&2; exit 2 ;;
esac

cd "$(dirname "$0")"
web=$(pwd)
. ./deps.sh
cp "$web/day-serve.mjs" "$work/"

if [ -n "$record" ]; then
    mkdir "$work/record"
    # the build goes to /tmp, never to the checkout's target, unless CARGO_TARGET_DIR says where
    (cd "$web/.." && COLLAB_WEB_DAY_DIR="$work/record" CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$cache/target}" \
        cargo nextest run --locked -E 'test(sdk_web_day_fixture)')
    cp "$work/record/paper-kite.jsonl" "$work/fixtures/paper-kite.jsonl"
fi

npx vite build --outDir "$work/dist" --logLevel warn
# The server needs Node and the build only: other web runs may now prune the cached dependencies.
exec 3>&-
node "$work/day-serve.mjs" "$work/dist"
