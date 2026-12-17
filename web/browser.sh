#!/bin/sh
# Start the Chromium checks in the cached web workspace.
set -eu
cd "$(dirname "$0")"
. ./deps.sh
COLLAB_WEB_BROWSER_WORK=
if [ -z "${COLLAB_WEB_BUILD_WORK:-}" ]; then
    COLLAB_WEB_BROWSER_WORK=$work
fi
export COLLAB_WEB_BROWSER_WORK
# Keep the PID that the caller can interrupt. Node owns cleanup after exec.
exec node tools/framework-browser.mjs "$@"
