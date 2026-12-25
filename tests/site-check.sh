#!/bin/sh
# Generate the sample session offline, then check the public replay in Chromium.
set -eu
cd "$(dirname "$0")/.."
trial=$(mktemp -d /tmp/collab-site.XXXXXXXX)
trap 'rm -rf "$trial"' EXIT
export COLLAB_SITE_RECORDINGS="$trial"
cargo nextest run --locked -E 'test(sdk_site_replay_fixture)'
(
    cd web
    . ./deps.sh
    node node_modules/vite/bin/vite.js build --config vite.site.config.ts --outDir "$trial/site"
    node tools/site-replay-check.mjs "$trial/site" "${COLLAB_SITE_SHOTS:-}"
)
