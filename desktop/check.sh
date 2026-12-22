#!/bin/sh
set -eu

cd "$(dirname "$0")"
cargo fmt --check
cargo clippy -q --all-targets -- -D warnings
node --test tests/window-theme.mjs tests/address-notice.mjs tests/address-caption.mjs tests/verify-update.mjs

if [ "$(uname -s)" = Linux ]; then
    exec xvfb-run -a cargo nextest run
fi
exec cargo nextest run
