#!/bin/sh
set -eu

cd "$(dirname "$0")"
cargo fmt --check
cargo clippy -q --all-targets -- -D warnings

if [ "$(uname -s)" = Linux ]; then
    exec xvfb-run -a cargo nextest run
fi
exec cargo nextest run
