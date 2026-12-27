#!/bin/sh
# Build a local .app with an ad hoc signature, or with --release the signed app, its .dmg and its updater package.
set -eu
usage() { echo 'Usage: sh desktop/package/package-macos.sh [--stage | --release [UPDATER_CONFIG] | --bundle-release]' >&2; exit 2; }
fail() { echo "$1" >&2; exit 1; }
release=false
stage=false
staged=false
if [ "$#" -gt 0 ]; then
    case $1 in
        --stage) [ "$#" -eq 1 ] || usage; stage=true ;;
        --bundle-release) [ "$#" -eq 1 ] || usage; release=true; staged=true ;;
        --release) [ "$#" -le 2 ] || usage; release=true ;;
        *) usage ;;
    esac
fi
[ "$(uname -s)" = Darwin ] || fail 'Run this command on macOS.'
[ "$(tauri --version)" = 'tauri-cli 2.12.6' ] || fail 'Install @tauri-apps/cli 2.12.6 and put tauri on PATH.'
here=$(cd "$(dirname "$0")/.." && pwd)
if "$release" || "$stage"; then
    config=${2:-$here/updater.conf.json}
    case $config in /*) ;; *) config=$PWD/$config ;; esac
    if "$release"; then
        node -e '
const {pubkey, endpoints} = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")).plugins.updater;
if (!pubkey || !endpoints.length) process.exit(1);' "$config" || fail "Add the update public key and address to $config."
    fi
    TAURI_CONFIG=$(cat "$config")
    export TAURI_CONFIG
fi
if "$release"; then
    needed='TAURI_SIGNING_PRIVATE_KEY APPLE_SIGNING_IDENTITY'
    # The identity "-" makes an ad hoc trial package. verify-macos.sh rejects it for a release.
    [ "${APPLE_SIGNING_IDENTITY:-}" = - ] || needed="$needed APPLE_ID APPLE_PASSWORD APPLE_TEAM_ID"
    for name in $needed; do
        eval "[ -n \"\${$name:-}\" ]" || fail "Set $name."
    done
elif ! "$stage"; then
    unset TAURI_CONFIG
fi
cd "$here"
export CARGO_TARGET_DIR="$PWD/target/macos"
# Build scripts do not need the signing secrets.
without_signing_keys() {
    env -u TAURI_SIGNING_PRIVATE_KEY -u TAURI_SIGNING_PRIVATE_KEY_PASSWORD -u APPLE_CERTIFICATE -u APPLE_CERTIFICATE_PASSWORD \
        -u APPLE_ID -u APPLE_PASSWORD -u APPLE_API_ISSUER -u APPLE_API_KEY -u APPLE_API_KEY_PATH "$@"
}
target=$(rustc --print host-tuple)
licenses="$CARGO_TARGET_DIR/rust-licenses.txt"
if ! "$staged"; then
mkdir -p "$CARGO_TARGET_DIR/sidecars"
messages="$CARGO_TARGET_DIR/collab-desktop-build.json"
without_signing_keys cargo build --release --locked --bin collab-desktop --features packaged --message-format=json-render-diagnostics > "$messages"
# Take the icon and the Web page that this build's script made, not an older build's.
out=$(node -e '
const lines = require("fs").readFileSync(process.argv[1], "utf8").split("\n").filter(Boolean).map(line => JSON.parse(line));
const app = lines.find(m => m.reason === "compiler-artifact" && m.target.name === "collab-desktop" && m.executable);
const build = app && lines.find(m => m.reason === "build-script-executed" && m.package_id === app.package_id);
if (!build) process.exit(1);
console.log(build.out_dir);' "$messages") || fail 'The desktop build reported no build script output.'
# The CLI embeds the page that the desktop build made, so the app holds one version of it.
[ -f "$out/web/SHA256SUMS" ] || fail 'The desktop build made no Web page for the CLI.'
export COLLAB_WEB_PACKAGE="$out/web"
without_signing_keys cargo build --release --locked --manifest-path ../Cargo.toml --bin collab --features packaged-cli,embedded-web
install -m 755 "$CARGO_TARGET_DIR/release/collab" "$CARGO_TARGET_DIR/sidecars/collab-$target"
without_signing_keys python3 ../release/rust_licenses.py --desktop "$target" --output "$licenses"
[ -s "$licenses" ] || fail 'The desktop Rust licence file is missing or empty.'
# The Dock and notifications show the bundle's icon.
# icns keeps a 1024 px image only as 512 pt at 2x. The bundler reads the scale from the @2x name.
install -m 644 "$out/icon-macos.png" "$CARGO_TARGET_DIR/icon@2x.png"
# Exercise the staged CLI before transferring it to the release signer.
if "$stage"; then
    if [ "${COLLAB_PACKAGE_SMOKE:-1}" = 1 ]; then
        sh ../tests/release-smoke.sh "$CARGO_TARGET_DIR/sidecars/collab-$target" "$COLLAB_WEB_PACKAGE"
    fi
    exit
fi
fi
[ -s "$licenses" ] || fail 'The staged desktop Rust licence file is missing or empty.'
# An older build's packages must not pass for this one's.
rm -rf "$CARGO_TARGET_DIR/release/bundle"
if "$release"; then
    tauri bundle --bundles app,dmg --config "$config" --ci --no-binary-patching
else
    unset APPLE_SIGNING_IDENTITY APPLE_CERTIFICATE APPLE_CERTIFICATE_PASSWORD
    unset APPLE_ID APPLE_PASSWORD APPLE_TEAM_ID APPLE_API_ISSUER APPLE_API_KEY APPLE_API_KEY_PATH
    tauri bundle --bundles app --ci --no-binary-patching
fi
cmp -s "$licenses" "$CARGO_TARGET_DIR/release/bundle/macos/Collab.app/Contents/Resources/rust-licenses.txt" ||
    fail 'Collab.app does not contain the staged Rust licence file.'
if ! "$staged"; then
    sh ../tests/release-smoke.sh "$CARGO_TARGET_DIR/release/bundle/macos/Collab.app/Contents/MacOS/collab" "$COLLAB_WEB_PACKAGE"
fi
