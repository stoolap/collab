#!/bin/sh
# Test maintainer scripts from a built Collab .deb in a trial root.
set -eu

[ "$#" -eq 1 ] || { echo 'Usage: sh desktop/tests/deb.sh PACKAGE.deb' >&2; exit 2; }
[ "$(id -u)" -ne 0 ] || { echo 'Run this test as a regular user.' >&2; exit 2; }
package=$(realpath "$1")
trial=$(mktemp -d)
trap 'rm -rf "$trial"' EXIT
trap 'exit 1' HUP INT TERM
root=$trial/root
link=$root/usr/bin/collab
target=../lib/collab-desktop/collab

new_root() {
    rm -rf "$root"
    mkdir -p "$root/usr/bin" "$root/var/lib/dpkg"
}

D() {
    dpkg --root="$root" --force-not-root --force-script-chrootless --force-depends --log=/dev/null "$@"
}

installed() {
    [ "$(dpkg-query --root="$root" -W -f='${Status}' collab-desktop)" = 'install ok installed' ]
}

echo 'Clean install uses the packaged CLI'
new_root
D -i "$package"
installed
test "$(readlink "$link")" = "$target"
test "$("$link" --version)" = "collab $(dpkg-deb -f "$package" Version)"

echo 'Upgrade leaves the link in place'
# Reinstalling the same version also calls prerm with the upgrade action.
touch -h -t 200001010000 "$link"
stamp=$(stat -c '%i %y' "$link")
D -i "$package"
installed
test "$(readlink "$link")" = "$target"
test "$(stat -c '%i %y' "$link")" = "$stamp"

echo 'Removal deletes the package link'
D -r collab-desktop
test ! -e "$link"
test ! -L "$link"

echo 'An unmanaged file survives install and removal'
new_root
printf '%s\n' unmanaged >"$link"
D -i "$package"
installed
test "$(cat "$link")" = unmanaged
D -r collab-desktop
test "$(cat "$link")" = unmanaged

echo 'A file owned by another package survives install and removal'
other=$trial/other
mkdir -p "$other/DEBIAN" "$other/usr/bin"
cat >"$other/DEBIAN/control" <<'EOF'
Package: collab-test-other
Version: 1
Architecture: all
Maintainer: Collab test
Description: Owner of a test command
EOF
printf '%s\n' managed >"$other/usr/bin/collab"
dpkg-deb --build --root-owner-group "$other" "$trial/other.deb"
new_root
D -i "$trial/other.deb"
D -i "$package"
installed
test "$(cat "$link")" = managed
D -r collab-desktop
test "$(cat "$link")" = managed

echo 'A foreign dangling link survives install and removal'
new_root
ln -s missing "$link"
D -i "$package"
installed
test "$(readlink "$link")" = missing
D -r collab-desktop
test "$(readlink "$link")" = missing
