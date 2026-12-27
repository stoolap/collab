#!/bin/sh
# Build a local Linux package, or prepare a package and checksum for release signing.
set -eu
release=false
if [ "${1:-}" = --release ]; then
    release=true
    shift
fi
[ "$#" -eq 1 ] || { echo 'Usage: sh desktop/package/package.sh [--release] OUTPUT.deb' >&2; exit 2; }
case $1 in /*) dest=$1 ;; *) dest=$PWD/$1 ;; esac
arch=$(dpkg --print-architecture)
if "$release"; then
    [ "$arch" = amd64 ] || { echo 'The release package requires amd64.' >&2; exit 2; }
    [ "${dest##*/}" = collab-desktop-x86_64-unknown-linux-gnu.deb ] || {
        echo 'Name the release package collab-desktop-x86_64-unknown-linux-gnu.deb.' >&2
        exit 2
    }
fi
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target}
CARGO_TARGET_DIR=$(realpath -m "$CARGO_TARGET_DIR")

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
trap 'exit 1' HUP INT TERM
chmod 755 "$stage"
cargo build --release --locked --bin collab-desktop --features packaged --message-format=json-render-diagnostics >"$stage/build.json"
out=$(node -e '
const lines = require("fs").readFileSync(process.argv[1], "utf8").split("\n").filter(Boolean).map(line => JSON.parse(line));
const app = lines.find(m => m.reason === "compiler-artifact" && m.target.name === "collab-desktop" && m.executable);
const build = app && lines.find(m => m.reason === "build-script-executed" && m.package_id === app.package_id);
if (!build) process.exit(1);
console.log(build.out_dir);' "$stage/build.json") || { echo 'The desktop build reported no build script output.' >&2; exit 1; }
rm "$stage/build.json"
# The CLI embeds the page that the desktop build made, so the package holds one version of it.
[ -f "$out/web/SHA256SUMS" ] || { echo 'The desktop build made no Web page for the CLI.' >&2; exit 1; }
COLLAB_WEB_PACKAGE="$out/web" cargo build --release --locked --manifest-path ../Cargo.toml --bin collab --features packaged-cli,embedded-web
install -Dm755 "$CARGO_TARGET_DIR/release/collab" "$stage/usr/lib/collab-desktop/collab"
install -Dm755 "$CARGO_TARGET_DIR/release/collab-desktop" "$stage/usr/bin/collab-desktop"
install -Dm644 package/collab-desktop.desktop "$stage/usr/share/applications/collab-desktop.desktop"
install -Dm644 "$out/web/assets/icon-192.png" "$stage/usr/share/icons/hicolor/192x192/apps/collab-desktop.png"
licenses="$stage/rust-licenses.txt"
python3 ../release/rust_licenses.py --desktop "$(rustc --print host-tuple)" --output "$licenses"
[ -s "$licenses" ] || { echo 'The desktop Rust licence file is missing or empty.' >&2; exit 1; }
install -Dm644 "$licenses" "$stage/usr/share/doc/collab-desktop/rust-licenses.txt"
rm "$licenses"
version=$("$stage/usr/lib/collab-desktop/collab" --version)
version=${version#collab }
app=$(cargo pkgid --locked)
[ "${app##*@}" = "$version" ] || { echo 'The packaged CLI and desktop versions differ.' >&2; exit 1; }
if [ "${COLLAB_PACKAGE_SMOKE:-1}" = 1 ]; then
    sh ../tests/release-smoke.sh "$stage/usr/lib/collab-desktop/collab" "$out/web"
fi
mkdir "$stage/DEBIAN"
cat >"$stage/DEBIAN/control" <<EOF
Package: collab-desktop
Version: $version
Architecture: $arch
Maintainer: Stoolap Contributors
Depends: libwebkit2gtk-4.1-0, libgtk-3-0
Description: Collab's native project window
EOF
cat >"$stage/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -eu
link=${DPKG_ROOT:-}/usr/bin/collab
if [ "$1" = configure ] && [ ! -e "$link" ] && [ ! -L "$link" ]; then
    ln -sT ../lib/collab-desktop/collab "$link"
fi
EOF
cat >"$stage/DEBIAN/prerm" <<'EOF'
#!/bin/sh
set -eu
link=${DPKG_ROOT:-}/usr/bin/collab
if [ "$1" = remove ] && [ "$(readlink "$link")" = ../lib/collab-desktop/collab ]; then
    rm "$link"
fi
EOF
chmod 755 "$stage/DEBIAN/postinst" "$stage/DEBIAN/prerm"
dpkg-deb --build --root-owner-group "$stage" "$dest"
if "$release"; then
    (cd "$(dirname "$dest")" && sha256sum -- "${dest##*/}") >"$dest.sha256"
fi
