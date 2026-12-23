#!/bin/sh
# Run the Web and desktop-start scenes from a selected revision.
set -eu
mode=$1 revision=$2
corpus=$(cd "$3" && pwd)
live=$(cd "$4" && pwd)
mkdir -p "$5"
out=$(cd "$5" && pwd)
here=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
root=$(git -C "$here" rev-parse --show-toplevel)
case "$mode" in audit|capture) ;; *) exit 2 ;; esac
df -h /tmp
. "$here/../local.sh"
measure_local_trial
commit=$(git -C "$root" rev-parse "$revision^{commit}")
git -C "$root" archive --output="$trial/source.tar" "$commit" web desktop src/app/logo.svg
tar -xf "$trial/source.tar" -C "$trial"
rm -- "$trial/source.tar"
printf 'Web source: %s\n' "$commit"
(
    cd "$trial/web"
    . ./deps.sh
    case "$mode" in
        audit)
            node "$here/audit.mjs" "$trial" "$commit" "$corpus" "$live" "$out"
            for theme in light dark; do
                AUDIT_THEME=$theme node "$here/audit.mjs" "$trial" "$commit" "$corpus" "$live" "$out" "$out/captures"
            done
            ;;
        capture) node "$here/capture.mjs" "$trial" "$commit" "$corpus" "$live" "$out" ;;
    esac
)
