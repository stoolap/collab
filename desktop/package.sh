#!/bin/sh
# Build a local Linux package, or prepare a package and checksum for release signing.
set -eu
release=false
if [ "${1:-}" = --release ]; then
    release=true
    shift
fi
[ "$#" -eq 1 ] || { echo 'Usage: sh desktop/package.sh [--release] OUTPUT.deb' >&2; exit 2; }
case $1 in /*) dest=$1 ;; *) dest=$PWD/$1 ;; esac
arch=$(dpkg --print-architecture)
if "$release"; then
    [ "$arch" = amd64 ] || { echo 'The release package requires amd64.' >&2; exit 2; }
    [ "${dest##*/}" = collab-desktop-x86_64-unknown-linux-gnu.deb ] || {
        echo 'Name the release package collab-desktop-x86_64-unknown-linux-gnu.deb.' >&2
        exit 2
    }
fi
cd "$(dirname "$0")"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target}
CARGO_TARGET_DIR=$(realpath -m "$CARGO_TARGET_DIR")
cargo build --release --locked --manifest-path ../Cargo.toml --bin collab --features packaged-cli
cargo build --release --locked --bin collab-desktop

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
trap 'exit 1' HUP INT TERM
chmod 755 "$stage"
install -Dm755 "$CARGO_TARGET_DIR/release/collab" "$stage/usr/lib/collab-desktop/collab"
install -Dm755 "$CARGO_TARGET_DIR/release/collab-desktop" "$stage/usr/bin/collab-desktop"
version=$("$stage/usr/lib/collab-desktop/collab" --version)
version=${version#collab }
app=$(cargo pkgid --locked)
[ "${app##*@}" = "$version" ] || { echo 'The packaged CLI and desktop versions differ.' >&2; exit 1; }
mkdir "$stage/DEBIAN"
cat >"$stage/DEBIAN/control" <<EOF
Package: collab-desktop
Version: $version
Architecture: $arch
Maintainer: Stoolap Contributors
Depends: libwebkit2gtk-4.1-0, libgtk-3-0
Description: Collab's native project window
EOF
dpkg-deb --build --root-owner-group "$stage" "$dest"
if "$release"; then
    (cd "$(dirname "$dest")" && sha256sum -- "${dest##*/}") >"$dest.sha256"
fi
