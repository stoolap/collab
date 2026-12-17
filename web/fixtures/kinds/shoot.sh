#!/bin/sh
# Draw each kind fixture in an offscreen Tern session and shoot it, light and
# dark. Usage: shoot.sh [--out DIR] [--size WxH] [KIND...] (default: every
# *.jsonl here). Tern's settings, state and caches go to a fresh directory, so
# no setting of the person's Tern changes a shot. A fixture that Tern answers
# with an `error` event fails the run.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
out=${TMPDIR:-/tmp}/tern-kinds
size=1000x1000
while [ $# -gt 0 ]; do
  case $1 in
    --out) out=$2; shift 2 ;;
    --size) size=$2; shift 2 ;;
    --) shift; break ;;
    -*) echo "shoot.sh: unknown option $1" >&2; exit 2 ;;
    *) break ;;
  esac
done
command -v tern >/dev/null || { echo 'shoot.sh: tern is required' >&2; exit 1; }
node=$(command -v node) || { echo 'shoot.sh: node is required' >&2; exit 1; }
[ $# -gt 0 ] || set -- $(cd "$here" && ls *.jsonl | sed 's/\.jsonl$//')

tmp=$(mktemp -d "${TMPDIR:-/tmp}/tern-kinds.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/sc" "$tmp/config" "$tmp/cache" "$tmp/state" "$tmp/data" "$out"
for kind do
  [ -f "$here/$kind.jsonl" ] || { echo "shoot.sh: no $kind.jsonl" >&2; exit 2; }
  # The last `out` line's time, so the shot waits for streamed frames.
  last=$(sed -n 's/^{"t":\([0-9]*\),"dir":"out".*/\1/p' "$here/$kind.jsonl" | tail -1)
  {
    echo ready
    echo "run \"KINDS_ERRORS='$tmp/$kind.errors' '$node' '$here/play.mjs' '$here/$kind.jsonl'\""
    echo "wait $((${last:-0} + 1500))"
    echo "shot $kind"
  } > "$tmp/sc/$kind.txt"
done

version=$(tern --version)
XDG_CONFIG_HOME=$tmp/config XDG_CACHE_HOME=$tmp/cache XDG_STATE_HOME=$tmp/state XDG_DATA_HOME=$tmp/data \
  tern shot "$tmp/sc" --out "$out" --flat --size "$size" --theme both
printf '%s\n' "$version" > "$out/TERN-VERSION"

failed=0
for kind do
  if [ -s "$tmp/$kind.errors" ]; then
    printf 'shoot.sh: Tern answered %s.jsonl with an error:\n' "$kind" >&2
    cat "$tmp/$kind.errors" >&2
    failed=1
  fi
done
[ "$failed" = 0 ] || exit 1
printf '%s: %s\n' "$version" "$out"
