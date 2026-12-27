#!/bin/sh
# Check the desktop pages and crate. Arguments go to `cargo nextest run`.
# COLLAB_WEB_DEPS_CACHED_ONLY=0 installs the locked Web dependencies if they are not cached.
set -eu

cd "$(dirname "$0")"
desktop=$PWD
(
    cd ../web
    COLLAB_WEB_DEPS_CACHED_ONLY=${COLLAB_WEB_DEPS_CACHED_ONLY:-1}
    . ./deps.sh
    node node_modules/typescript/bin/tsc -p "$desktop/tsconfig.json"
    node --test "$desktop/tests/page-names.mjs" "$desktop/tests/projects-page.mjs" "$desktop/tests/tab-tip-row.mjs"
)
sh tests/measure/check.sh
cargo fmt --check
# No release has the terminal tab yet. So check the app without it, and test the app with it.
cargo clippy -q -- -D warnings
cargo clippy -q --all-targets --features trial-console -- -D warnings
node --test tests/window-theme.mjs tests/window-buttons.mjs tests/address-notice.mjs tests/address-link.mjs tests/page-requests.mjs tests/tab-tip.mjs tests/verify-update.mjs
case $(uname -s) in
    MINGW*|MSYS*) powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File tests/windows-nsis-stage.ps1 ;;
esac

# The tests outside Windows start the CLI. Build it once here: tests that each run Cargo wait for each other past their limit.
case $(uname -s) in
MINGW* | MSYS*) ;;
*)
    target=${CARGO_TARGET_DIR:-../target}
    cargo build --locked --manifest-path ../Cargo.toml --bin collab --target-dir "$target"
    COLLAB_DESKTOP_TEST_CLI=$(cd "$target/debug" && pwd -P)/collab
    export COLLAB_DESKTOP_TEST_CLI
    ;;
esac
# The repository's nextest limits: a test that hangs ends with its name.
# On Linux each window test starts its own display. Without this one, a test that forgets it fails.
if [ "$(uname -s)" = Linux ]; then
    env -u DISPLAY -u WAYLAND_DISPLAY cargo nextest run --config-file ../.config/nextest.toml only_a_build_with_the_terminal_tab
fi
exec env -u DISPLAY -u WAYLAND_DISPLAY cargo nextest run --features trial-console --config-file ../.config/nextest.toml "$@"
