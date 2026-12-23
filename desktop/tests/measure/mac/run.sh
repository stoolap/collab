#!/bin/sh
# Run an archived trial package under `collab lock mac`.
set -eu
app=$1 out=$2 mode=$3 version=$4
case "$mode:$version" in cpu:before|cpu:after|cycles:after|window:after) ;; *) exit 2 ;; esac
test -f "$app"
if [ "$mode" = cycles ]; then test -x "${TRIAL_WEB_CLI:-}"; fi
here=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
mkdir -p "$out"
. "$here/../local.sh"
measure_local_trial
absolute() { (CDPATH='' cd -- "$(dirname "$1")" && printf '%s/%s\n' "$PWD" "$(basename "$1")"); }
ln -s "$(absolute "$app")" "$trial/app.tgz"
set -- app.tgz
if [ "$mode" = cycles ]; then
    ln -s "$(absolute "$TRIAL_WEB_CLI")" "$trial/far-collab"
    set -- "$@" far-collab
fi
tar chf "$trial/input.tar" -C "$trial" "$@" -C "$here" drive.m keys.swift lib.mjs "$mode.mjs"

# The remote shell owns the directory for the whole session. Do not make a second SSH call to clean up.
remote=$(cat <<'REMOTE'
set -eu
trial=
finish() {
    status=$?
    trap - EXIT
    if [ -n "$trial" ]; then
        if [ -d "$trial/evidence" ]; then tar cz --no-xattrs -C "$trial/evidence" . || status=1; fi
        rm -rf -- "$trial" || status=1
    fi
    exit "$status"
}
trap finish EXIT
trap "exit 1" HUP INT TERM
trial=$(mktemp -d "${TMPDIR:-/tmp}/collab-measure.XXXXXXXX")
cd "$trial"
{
    mkdir evidence
    tar xf -
    tar xzf app.tgz
    xcrun swiftc -o keys keys.swift
    xcrun clang -fobjc-arc -dynamiclib -framework Cocoa -framework WebKit -o drive.dylib drive.m
    codesign --verify Collab.app
    test -f "$PWD/drive.dylib"
    if pgrep -x collab-desktop >/dev/null || ! ./keys 1 idle || ! ./keys 1 screen; then
        echo "NOT MEASURED: Collab is running, the screen is protected, or input was seen in the last 60 s."
        exit 5
    fi
    node=$(command -v node || printf "%s" /opt/homebrew/bin/node)
    TRIAL_MAY=$(./keys 1 capture) "$node" "$PWD/$1.mjs" "$PWD" "$2" </dev/null
} >&2
REMOTE
)
status=0
ssh -o ConnectTimeout=15 mac "sh -c '$remote' sh '$mode' '$version'" < "$trial/input.tar" > "$trial/evidence.tgz" || status=$?
if [ -s "$trial/evidence.tgz" ]; then tar xzf "$trial/evidence.tgz" -C "$out"; fi
exit "$status"
