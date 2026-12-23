#!/bin/sh
set -eu

cd "$(dirname "$0")"
desktop=$PWD
(
    cd ../web
    COLLAB_WEB_DEPS_CACHED_ONLY=1
    . ./deps.sh
    node node_modules/typescript/bin/tsc -p "$desktop/tsconfig.json"
    node --test "$desktop/tests/page-names.mjs" "$desktop/tests/projects-page.mjs"
)
sh tests/measure/check.sh
cargo fmt --check
cargo clippy -q --all-targets -- -D warnings
node --test tests/window-theme.mjs tests/address-notice.mjs tests/page-requests.mjs tests/verify-update.mjs

if [ "$(uname -s)" = Linux ]; then
    exec xvfb-run -a cargo nextest run
fi
exec cargo nextest run
