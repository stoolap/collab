#!/bin/sh
# Build a local .app without a signing certificate or notarization.
set -eu
[ "$#" -eq 0 ] || { echo 'Usage: sh desktop/package-macos.sh' >&2; exit 2; }
[ "$(uname -s)" = Darwin ] || { echo 'Run this command on macOS.' >&2; exit 1; }
[ "$(tauri --version)" = 'tauri-cli 2.12.6' ] || { echo 'Install @tauri-apps/cli 2.12.6 and put tauri on PATH.' >&2; exit 1; }
cd "$(dirname "$0")"
export CARGO_TARGET_DIR="$PWD/target/macos"
target=$(rustc --print host-tuple)
cargo build --release --locked --manifest-path ../Cargo.toml --bin collab
cargo build --release --locked --bin collab-desktop
mkdir -p "$CARGO_TARGET_DIR/sidecars"
install -m 755 "$CARGO_TARGET_DIR/release/collab" "$CARGO_TARGET_DIR/sidecars/collab-$target"
# The Dock and notifications show the bundle's icon. Make it from the logo the last build drew.
icon=$(find "$CARGO_TARGET_DIR/release/build" -path '*/collab-desktop*/out/web/assets/icon-512.png' -exec ls -t {} + | head -n 1)
[ -n "$icon" ] || { echo 'The desktop build drew no icon-512.png.' >&2; exit 1; }
install -m 644 "$icon" "$CARGO_TARGET_DIR/icon.png"
unset APPLE_SIGNING_IDENTITY APPLE_CERTIFICATE APPLE_CERTIFICATE_PASSWORD
unset APPLE_ID APPLE_PASSWORD APPLE_TEAM_ID APPLE_API_ISSUER APPLE_API_KEY APPLE_API_KEY_PATH
tauri bundle --bundles app --ci --no-binary-patching
