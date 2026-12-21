#!/bin/sh
# Build a private, complete live page. The caller owns version selection.
set -eu
[ "$#" -eq 1 ] || { echo 'Usage: sh web/build.sh DIRECTORY' >&2; exit 2; }
umask 077
dest=$1
case $dest in /*) ;; *) dest=$PWD/$dest ;; esac
parent=$(dirname "$dest")
[ ! -e "$dest" ] && [ ! -L "$dest" ] || { echo 'The web install directory already exists.' >&2; exit 1; }
cd "$(dirname "$0")"
. ./deps.sh
stage=$(mktemp -d "$parent/.collab-live.XXXXXXXX")
trap 'web_work_cleanup; rm -rf "$stage"' EXIT
node tools/build-live.mjs "$stage" "$dest"
