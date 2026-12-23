#!/bin/sh
# Run on Ultra under collab lock win. Start from an extracted NSIS runtime archive.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
if [ "$#" -ne 4 ]; then
    echo 'usage: run.sh APP.tgz OUT before|after cpu|shot|cold|cold-settled|cycles' >&2
    exit 2
fi
package=$1 out=$2 variant=$3 phase=$4
case "$variant/$phase" in
    before/cpu|after/cpu|after/shot|after/cold|after/cold-settled|after/cycles) ;;
    *) echo 'unsupported variant and measurement' >&2; exit 2 ;;
esac
test -s "$package"
package=$(realpath -- "$package")
mkdir -- "$out"
. "$here/../local.sh"
measure_local_trial
remote=collab-measure-${trial##*.}
claim=$remote.$(node -p "require('node:crypto').randomUUID()")
ps() {
    ssh -T -o BatchMode=yes -o ConnectTimeout=15 -o ServerAliveInterval=15 -o ServerAliveCountMax=8 win \
        "powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command \"$1\"" </dev/null
}
cleanup() {
    status=$?
    trap - EXIT
    ps "if (Test-Path -LiteralPath '$claim' -PathType Leaf) { if (Test-Path './$remote/session-start.ps1') { & './$remote/session-start.ps1' -Cleanup }; if (Test-Path '$remote') { cmd.exe /c rmdir /s /q $remote }; if (Test-Path '$remote') { throw 'Trial folder remains' }; Remove-Item -LiteralPath '$claim' -ErrorAction Stop; 'Trial folder removed' }" || status=1
    rmdir "$trial" || status=1
    exit "$status"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
# Reserve a new path before creating its directory. Cleanup can check this
# run's reservation even if SSH disconnects before returning success.
ps "if (Test-Path -LiteralPath '$remote') { throw 'Trial folder already exists' }; New-Item -ItemType File -ErrorAction Stop '$claim' | Out-Null; New-Item -ItemType Directory -ErrorAction Stop '$remote' | Out-Null"
scp -q -o BatchMode=yes "$here/session-start.ps1" "win:$remote/"
scp -q -o BatchMode=yes "$here/session.ps1" "$here/probe.ps1" "$here/fixture.mjs" \
    "$here/cpu.mjs" "$here/cpu.ps1" "$here/native.mjs" "$here/window.ps1" "win:$remote/"
scp -q -o BatchMode=yes "$package" "win:$remote/app.tgz"
ps "& './$remote/session-start.ps1' -Variant '$variant' -Phase '$phase'"
scp -q -o BatchMode=yes "win:$remote/evidence.tgz" "$out/"
tar -xzf "$out/evidence.tgz" -C "$out"
