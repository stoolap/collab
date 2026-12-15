#!/bin/sh
# Exercise tern-check.sh on made PNGs, with no Tern and no build: what passes,
# what it catches, each error, and that check never writes the baseline.
set -eu
shots=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
for tool in ffmpeg ffprobe git python3; do
  command -v "$tool" >/dev/null || { echo "tern-check-test: $tool is required" >&2; exit 1; }
done

# An old baseline archives the original inbox scene; only a new archive
# selects the desktop override and starts each theme in a fresh home.
python3 -I - "$shots/tern-check.py" "$tmp/archive-shots" <<'PY'
import runpy
import sys
from pathlib import Path

overrides = runpy.run_path(sys.argv[1])["scene_overrides"]
scenes = Path(sys.argv[2])
variant = scenes / "tern-check" / "inbox-desktop.txt"
variant.parent.mkdir(parents=True)
(scenes / "inbox.txt").touch()
key = ("desktop", "inbox")
assert key not in overrides(scenes)
variant.touch()
assert overrides(scenes)[key] == ("inbox-desktop", ("light", "dark"))
phone = ("phone", "inbox")
assert overrides(scenes)[phone] == ("inbox", ("both",))
(variant.parent / "inbox-phone.txt").touch()
assert overrides(scenes)[phone] == ("inbox-phone", ("light", "dark"))
PY

repo=$tmp/repo
mkdir -p "$repo/tests/shots"
cp "$shots/tern-check.py" "$shots/tern-check.sh" "$repo/tests/shots/"
echo hello > "$repo/a.txt"
git -C "$repo" init -q
git -C "$repo" add .
git -C "$repo" -c user.name=t -c user.email=t@example.invalid commit -qm init
cmd="$repo/tests/shots/tern-check.sh"
export TERN_CHECK_BASELINE="$tmp/base" TERN_CHECK_SHOTS="$tmp/shots" TERN_CHECK_TERN=1.0

# png FILE [W H] [box …]: a white W×H image (200×100), with each box drawn black
png() {
  file=$1 w=${2:-200} h=${3:-100}
  shift 1
  [ $# -ge 2 ] && shift 2
  draw=null
  for box do draw="$draw,drawbox=$box:color=black:t=fill"; done
  mkdir -p "$(dirname "$file")"
  ffmpeg -v error -y -f lavfi -i "color=c=white:s=${w}x$h" -vf "$draw" -frames:v 1 "$file"
}
shoot() {
  rm -rf "$tmp/shots"
  png "$tmp/shots/desktop/s/a.png" 200 100 "x=10:y=10:w=40:h=20" "$@"
  png "$tmp/shots/phone/s/b.png" 100 200 "x=5:y=5:w=10:h=10"
}
digest() { (cd "$tmp/base" && find . -type f | sort | xargs sha256sum); }
ok() {
  "$cmd" "$@" > "$tmp/out" 2>&1 || { cat "$tmp/out" >&2; echo "expected success: $*" >&2; exit 1; }
}
expect() {
  want=$1 reason=$2
  shift 2
  status=0
  PATH=${run_path:-$PATH} "$cmd" "$@" > "$tmp/out" 2>&1 || status=$?
  if [ "$status" -ne "$want" ] || ! grep -qF -- "$reason" "$tmp/out"; then
    cat "$tmp/out" >&2
    echo "expected exit $want and \"$reason\", got $status: $*" >&2
    exit 1
  fi
}
# check: the expected outcome, and the baseline unchanged after it
check() {
  before=$(digest)
  expect "$@" check --out "$tmp/report"
  [ "$(digest)" = "$before" ] || { echo "check changed the baseline" >&2; exit 1; }
}

expect 2 'no baseline at' check
shoot
png "$tmp/shots/desktop/old/c.png"
ok record
grep -q '"tern": "1.0"' "$tmp/base/manifest.json"
expect 2 'a baseline is at' record
# --replace changes only the shots its manifest names; other files stay
echo keep > "$tmp/base/notes.txt"
mkdir "$tmp/base.new"
echo keep > "$tmp/base.new/keep"
shoot
ok record --replace
[ ! -e "$tmp/base/desktop/old" ] || { echo "record left a shot it no longer makes" >&2; exit 1; }
[ -f "$tmp/base/notes.txt" ] && [ -f "$tmp/base.new/keep" ] || { echo "record deleted a file it does not own" >&2; exit 1; }
# a full directory without a manifest is not a baseline: never replaced
mkdir "$tmp/other"
echo keep > "$tmp/other/keep"
export TERN_CHECK_BASELINE="$tmp/other"
expect 2 'no manifest.json' record --replace
echo '{' > "$tmp/other/manifest.json"
expect 2 'baseline is corrupt' record --replace
export TERN_CHECK_BASELINE="$tmp/base"
[ "$(ls "$tmp/other")" = "keep
manifest.json" ] || { echo "record wrote into a directory it does not own" >&2; exit 1; }
# --replace changes nothing when the old baseline is corrupt, or a new shot
# would write over a file the old manifest does not name
cp "$tmp/base/desktop/s/a.png" "$tmp/a.png"
png "$tmp/base/desktop/s/a.png"
expect 2 'baseline is corrupt: desktop/s/a.png' record --replace
cp "$tmp/a.png" "$tmp/base/desktop/s/a.png"
echo mine > "$tmp/base/desktop/s/c.png"
before=$(digest)
png "$tmp/shots/desktop/s/c.png"
expect 2 'is not a shot of the old baseline' record --replace
[ "$(digest)" = "$before" ] || { echo "record changed files after a refusal" >&2; exit 1; }
rm "$tmp/base/desktop/s/c.png"
# … or when an old shot's directory is now a link elsewhere
shoot
png "$tmp/shots/desktop/old/c.png"
ok record --replace
mv "$tmp/base/desktop/old" "$tmp/outside"
ln -s "$tmp/outside" "$tmp/base/desktop/old"
shoot
before=$(digest)
expect 2 'is a link or a file' record --replace
[ "$(digest)" = "$before" ] && [ -f "$tmp/outside/c.png" ] || { echo "record deleted through a link" >&2; exit 1; }
rm "$tmp/base/desktop/old"
mv "$tmp/outside" "$tmp/base/desktop/old"
ok record --replace
# … or when a new shot's directory is a file
echo mine > "$tmp/base/desktop/n"
png "$tmp/shots/desktop/n/d.png"
before=$(digest)
expect 2 'is a link or a file' record --replace
[ "$(digest)" = "$before" ] || { echo "record changed files after a refusal" >&2; exit 1; }
rm "$tmp/base/desktop/n"
shoot
echo change >> "$repo/a.txt"
expect 2 'uncommitted changes' record --replace
git -C "$repo" checkout -q -- a.txt
mkdir "$tmp/report"
echo keep > "$tmp/report/keep"

# the same shots pass, and say the version did not change
check 0 'all 2 shots match'
grep -qF 'the same Tern version' "$tmp/out"
# a patch below the threshold (100 px) passes
shoot "x=150:y=60:w=10:h=10"
check 0 'all 2 shots match'
grep -qF 'the largest patch of the shots that pass is 100 px (desktop/s/a.png)' "$tmp/out"
# a patch over it (900 px) is caught, with its place and a diff image
shoot "x=150:y=60:w=30:h=30"
check 1 'DIFF  desktop/s/a.png: 1 patch(es) over'
grep -qF 'x 144-184, y 56-96' "$tmp/out"
set -- "$tmp"/report/*/
[ $# -eq 1 ] && [ -s "$1/diff/desktop/s/a.png" ] && [ -s "$1/new/desktop/s/a.png" ]
# a second report goes in a new directory; the first and other files stay
check 1 'DIFF  desktop/s/a.png'
set -- "$tmp"/report/*/
[ $# -eq 2 ] && [ -f "$tmp/report/keep" ] || { echo "check deleted an earlier report" >&2; exit 1; }
# --out never names the baseline, a directory in it, one around it, or a link to it
ln -s "$tmp/base" "$tmp/link"
for out in "$tmp/base" "$tmp/base/desktop" "$tmp" "$tmp/link"; do
  before=$(digest)
  expect 2 'overlap' check --out "$out"
  [ "$(digest)" = "$before" ] || { echo "check --out $out changed the baseline" >&2; exit 1; }
done
# a new Tern version that matches says to record it
shoot
export TERN_CHECK_TERN=2.0
check 0 'Tern changed and the shots match'
export TERN_CHECK_TERN=1.0

# each broken input is an error, never a pass
shoot
rm "$tmp/shots/phone/s/b.png"
check 2 'phone/s/b.png: missing'
shoot
echo 'not a png' > "$tmp/shots/desktop/s/a.png"
check 2 'desktop/s/a.png: not a readable PNG'
shoot
png "$tmp/shots/desktop/s/a.png" 210 100
check 2 'desktop/s/a.png: size 210x100, baseline 200x100'
shoot
png "$tmp/shots/desktop/s/c.png"
check 2 'desktop/s/c.png: not in the baseline'

# a baseline that does not match its manifest, or names an unknown commit
shoot
cp "$tmp/base/desktop/s/a.png" "$tmp/a.png"
png "$tmp/base/desktop/s/a.png"
expect 2 'baseline is corrupt: desktop/s/a.png' check
cp "$tmp/a.png" "$tmp/base/desktop/s/a.png"
cp "$tmp/base/manifest.json" "$tmp/manifest.json"
python3 -I -c 'import json, sys
m = json.load(open(sys.argv[1])); m["commit"] = "0" * 40; json.dump(m, open(sys.argv[1], "w"))' "$tmp/base/manifest.json"
expect 2 'is not in this repository' check
cp "$tmp/manifest.json" "$tmp/base/manifest.json"
echo '{' > "$tmp/base/manifest.json"
expect 2 'baseline is corrupt: ' check
cp "$tmp/manifest.json" "$tmp/base/manifest.json"
check 0 'all 2 shots match'

# cells that change between record's rounds are left out; others are not
shoot
cp -r "$tmp/shots" "$tmp/round0"
cp -r "$tmp/shots" "$tmp/round1"
png "$tmp/round1/desktop/s/a.png" 200 100 "x=10:y=10:w=40:h=20" "x=120:y=40:w=30:h=30"
export TERN_CHECK_SHOTS="$tmp/round0:$tmp/round1"
expect 0 'noise: desktop/s/a.png' record --replace
export TERN_CHECK_SHOTS="$tmp/shots"
grep -q '"noise": {"desktop/s/a.png"' "$tmp/base/manifest.json"
shoot "x=125:y=45:w=20:h=20"
check 0 'all 2 shots match'
grep -qF 'note: 1 shots have cells that changed' "$tmp/out"
shoot "x=160:y=10:w=30:h=30"
check 1 'DIFF  desktop/s/a.png'

# a missing tool is named
mkdir "$tmp/bin"
for tool in python3 git dirname; do ln -s "$(command -v "$tool")" "$tmp/bin/$tool"; done
run_path=$tmp/bin
expect 2 'ffmpeg is required' check
for tool in ffmpeg ffprobe; do ln -s "$(command -v "$tool")" "$tmp/bin/$tool"; done
export TERN_CHECK_SHOTS=
expect 2 'tern is required' check
echo 'tern-check-test: ok'
