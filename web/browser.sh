#!/bin/sh
# Start the Chromium checks in the cached web workspace.
set -eu
export COLLAB_WEB_BROWSER_CALLER="$PWD"
cd "$(dirname "$0")"
export COLLAB_WEB_BROWSER_REPO="$(cd .. && pwd)"
. ./deps.sh
export COLLAB_WEB_BROWSER_CACHE="$cache"
# Keep the PID that the caller can interrupt. Pass only a workspace we made.
if [ -z "${COLLAB_WEB_BUILD_WORK:-}" ]; then
    exec node tools/framework-browser.mjs "$@" 7<"$run"
fi
exec node tools/framework-browser.mjs "$@" 7<&-
