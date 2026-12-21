#!/bin/sh
set -eu

cd "$(dirname "$0")"
export COLLAB_WEB_RUST_SRC="$PWD/../src"
. ./deps.sh
node --test tools/test-browser-setup.mjs tools/test-live-package.mjs
npm run check
