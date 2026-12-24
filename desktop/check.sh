#!/bin/sh
set -eu

cd "$(dirname "$0")"
desktop=$PWD
(
    cd ../web
    COLLAB_WEB_DEPS_CACHED_ONLY=1
    . ./deps.sh
    node node_modules/typescript/bin/tsc -p "$desktop/tsconfig.json"
    node --test "$desktop/tests/page-names.mjs" "$desktop/tests/projects-page.mjs" "$desktop/tests/tab-tip-row.mjs"
)
sh tests/measure/check.sh
cargo fmt --check
cargo clippy -q --all-targets -- -D warnings
node --test tests/window-theme.mjs tests/window-buttons.mjs tests/address-notice.mjs tests/page-requests.mjs tests/tab-tip.mjs tests/verify-update.mjs

# On Linux each window test starts its own display. Without this one, a test that forgets it fails.
exec env -u DISPLAY -u WAYLAND_DISPLAY cargo nextest run
