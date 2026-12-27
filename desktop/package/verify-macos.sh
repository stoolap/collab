#!/bin/sh
# Check the packages of `package-macos.sh --release` before they enter a release.
set -eu
[ "$#" -eq 2 ] || [ "$#" -eq 3 ] || { echo 'Usage: sh desktop/package/verify-macos.sh VERSION TEAM_ID [UPDATER_CONFIG]' >&2; exit 2; }
fail() { echo "$1" >&2; exit 1; }
version=${1#v} team=$2
here=$(cd "$(dirname "$0")" && pwd)
config=${3:-$here/../updater.conf.json}
bundle="$here/../target/macos/release/bundle"
app="$bundle/macos/Collab.app"
bin="$app/Contents/MacOS"
work=$(mktemp -d)
trap 'hdiutil detach -quiet "$work/dmg" 2>/dev/null || true; rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM

got=$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist")
[ "$got" = "$version" ] || fail "Collab.app has version $got, not $version."
got=$("$bin/collab" --version)
[ "$got" = "collab $version" ] || fail "The packaged CLI prints '$got', not 'collab $version'."
licenses="$app/Contents/Resources/rust-licenses.txt"
[ -s "$licenses" ] && cmp -s "$licenses" "$bundle/../../rust-licenses.txt" ||
    fail 'Collab.app does not contain the staged Rust licence file.'

# Without these values in the binary, the installed app never looks for an update and says nothing.
node -e '
const fs = require("fs"), app = fs.readFileSync(process.argv[1]);
const {pubkey, endpoints} = JSON.parse(fs.readFileSync(process.argv[2], "utf8")).plugins.updater;
if (!pubkey || !endpoints.length || ![pubkey, ...endpoints].every(value => app.includes(value))) process.exit(1);' "$bin/collab-desktop" "$config" ||
    fail "Collab.app does not contain the update address and key in $config."
node "$here/verify-update.mjs" "$bundle/macos/Collab.app.tar.gz" "$version" "$config" || fail 'The updater package is not valid.'
mkdir "$work/update" "$work/dmg"
tar -xzf "$bundle/macos/Collab.app.tar.gz" -C "$work/update"
diff -r "$app" "$work/update/Collab.app" || fail 'The updater package holds a different app.'
set -- "$bundle"/dmg/*.dmg
[ "$#" -eq 1 ] && [ -f "$1" ] || fail 'Expected one .dmg.'
hdiutil attach -quiet -nobrowse -readonly -mountpoint "$work/dmg" "$1"
diff -r "$app" "$work/dmg/Collab.app" || fail 'The .dmg holds a different app.'
echo "Collab.app, its CLI, the updater package and the .dmg are all $version."

for file in "$bin/collab" "$bin/collab-desktop"; do
    echo "Entitlements of ${file##*/}: $(codesign --display --entitlements - --xml "$file" 2>/dev/null | grep . || echo none)"
done
for file in "$bin/collab" "$bin/collab-desktop" "$app" "$1"; do
    codesign --verify --strict "$file" || fail "Invalid signature: $file"
    signature=$(LC_ALL=C codesign --display --verbose=4 "$file" 2>&1)
    echo "$signature" | grep -q '^Authority=Developer ID Application: ' || fail "Not signed with a Developer ID: $file"
    echo "$signature" | grep -Fxq "TeamIdentifier=$team" || fail "Not signed by team $team: $file"
    [ "$file" = "$1" ] || echo "$signature" | grep -Eq '^CodeDirectory .* flags=0x[[:xdigit:]]+\(([^)]*,)?runtime(,|\))' || fail "No hardened runtime: $file"
done
codesign --verify --deep --strict "$app" || fail 'Invalid signature inside Collab.app.'
xcrun stapler validate -q "$app" || fail 'Collab.app has no notarization ticket.'
spctl --assess --type execute "$app" || fail 'Gatekeeper rejects Collab.app.'
echo "Signed by team $team and notarized."
