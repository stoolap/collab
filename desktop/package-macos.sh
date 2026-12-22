#!/bin/sh
# Build a local .app without a signing certificate or notarization.
set -eu
[ "$#" -eq 0 ] || { echo 'Usage: sh desktop/package-macos.sh' >&2; exit 2; }
[ "$(uname -s)" = Darwin ] || { echo 'Run this command on macOS.' >&2; exit 1; }
[ "$(tauri --version)" = 'tauri-cli 2.12.6' ] || { echo 'Install @tauri-apps/cli 2.12.6 and put tauri on PATH.' >&2; exit 1; }
cd "$(dirname "$0")"
export CARGO_TARGET_DIR="$PWD/target/macos"
target=$(rustc --print host-tuple)
cargo build --release --locked --manifest-path ../Cargo.toml --bin collab --features packaged-cli
messages="$CARGO_TARGET_DIR/collab-desktop-build.json"
cargo build --release --locked --bin collab-desktop --features packaged --message-format=json-render-diagnostics > "$messages"
mkdir -p "$CARGO_TARGET_DIR/sidecars"
install -m 755 "$CARGO_TARGET_DIR/release/collab" "$CARGO_TARGET_DIR/sidecars/collab-$target"
# The Dock and notifications show the bundle's icon. Take the one this build's script drew, not an older build's.
out=$(node -e '
const lines = require("fs").readFileSync(process.argv[1], "utf8").split("\n").filter(Boolean).map(line => JSON.parse(line));
const app = lines.find(m => m.reason === "compiler-artifact" && m.target.name === "collab-desktop" && m.executable);
const build = app && lines.find(m => m.reason === "build-script-executed" && m.package_id === app.package_id);
if (!build) process.exit(1);
console.log(build.out_dir);' "$messages") || { echo 'The desktop build reported no build script output.' >&2; exit 1; }
# icns keeps a 1024 px image only as 512 pt at 2x. The bundler reads the scale from the @2x name.
install -m 644 "$out/icon-macos.png" "$CARGO_TARGET_DIR/icon@2x.png"
unset APPLE_SIGNING_IDENTITY APPLE_CERTIFICATE APPLE_CERTIFICATE_PASSWORD
unset APPLE_ID APPLE_PASSWORD APPLE_TEAM_ID APPLE_API_ISSUER APPLE_API_KEY APPLE_API_KEY_PATH
tauri bundle --bundles app --ci --no-binary-patching
