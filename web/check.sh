#!/bin/sh
set -eu

cd "$(dirname "$0")"
export COLLAB_WEB_RUST_SRC="$PWD/../src"
. ./deps.sh
npm run check
