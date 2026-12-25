#!/bin/sh
# CI's smoke test of one collab binary, with no
# account, provider or network: in a new HOME and repository, `collab
# doctor` answers, and `collab serve` starts, keeps what the person says,
# and stops. For an embedded build, compare all files over loopback.
#
# Usage: tests/release-smoke.sh BINARY [WEB_PACKAGE]
set -eu
[ "$#" -ge 1 ] && [ "$#" -le 2 ] || {
  echo 'usage: tests/release-smoke.sh BINARY [WEB_PACKAGE]' >&2
  exit 2
}
bin=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
package=
if [ "$#" -eq 2 ]; then package=$(cd "$2" && pwd); fi
work=$(mktemp -d)
serve=
kill_serve() {
  case $(uname -s) in
    MINGW* | MSYS* | CYGWIN*)
      # web serve runs the group in a child of a restart supervisor.
      # taskkill takes a Windows PID, not the shell's MSYS PID.
      winpid=$(cat "/proc/$serve/winpid") || return 1
      case $winpid in '' | 0 | *[!0-9]*) return 1 ;; esac
      MSYS2_ARG_CONV_EXCL='*' taskkill.exe /PID "$winpid" /T /F
      ;;
    *) kill "$serve" ;;
  esac
}
cleanup() {
  [ -z "$serve" ] || kill_serve >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT
fail() {
  echo "release smoke: $*" >&2
  exit 1
}
stop_serve() {
  kill_serve || fail "cannot stop $1"
  ended=0
  wait "$serve" 2>/dev/null || ended=$?
  serve=
  # allow up to 10 s for the group to stop answering
  tries=0
  until (collab status) 2>&1 | tee "$work/status.txt" | grep -q '^collab is not running for '; do
    tries=$((tries + 1))
    if [ "$tries" -ge 20 ]; then
      # show what still runs, so a failed release run tells why
      echo "status after $1 ended:" >&2
      cat "$work/status.txt" >&2
      case $(uname -s) in
        MINGW* | MSYS* | CYGWIN*)
          powershell -NoProfile -Command "Get-CimInstance Win32_Process | Where-Object { \$_.Name -match 'collab|git' } | Format-Table Name,ProcessId,ParentProcessId" >&2 || true
          ;;
        *) ps -eo pid,ppid,args | grep -F "$bin" | grep -v grep >&2 || true ;;
      esac
      fail "status still finds the group after $1 ended"
    fi
    sleep 0.5
  done
}

mkdir "$work/home" "$work/repo"
# git reaches no network (doctor looks for a newer release with it)
export HOME="$work/home" USERPROFILE="$work/home" GIT_ALLOW_PROTOCOL=file GIT_TERMINAL_PROMPT=0
# the binary's PATH holds git alone, so no provider CLI (claude, agy) and
# no gh runs. Windows' git.exe needs the DLLs beside it, and gh is not in
# its directory
git=$(command -v git)
case $(uname -s) in
  MINGW* | MSYS* | CYGWIN*) path=$(dirname "$git") ;;
  *)
    mkdir "$work/bin"
    ln -s "$git" "$work/bin/git"
    path="$work/bin"
    ;;
esac
# the binary gets only these variables, so no account token reaches it;
# Windows needs SYSTEMROOT and TEMP to start a process. It replaces the
# shell, so each call runs in a subshell: kill then stops serve itself
collab() {
  exec env -i HOME="$HOME" USERPROFILE="$HOME" PATH="$path" COLLAB_NO_UPDATE=1 GIT_ALLOW_PROTOCOL=file GIT_TERMINAL_PROMPT=0 \
    ${SYSTEMROOT:+"SYSTEMROOT=$SYSTEMROOT"} ${TEMP:+"TEMP=$TEMP"} ${TMP:+"TMP=$TMP"} "$bin" "$@"
}
cd "$work/repo"
git init -q
# `collab web serve` starts only where Git has a name and email for commits
git config user.name smoke
git config user.email smoke@invalid
git commit -q --allow-empty -m init

# a runner has no Claude Code: doctor says so and ends 1; 0 with it
rc=0
(collab doctor) >"$work/doctor.txt" 2>&1 || rc=$?
cat "$work/doctor.txt"
[ "$rc" -le 1 ] || fail "doctor ended with $rc"
grep -q 'data: ' "$work/doctor.txt" || fail 'doctor printed no data line'

(collab serve) </dev/null >"$work/serve.txt" 2>&1 &
serve=$!
tries=0
until (collab status) 2>/dev/null | grep -q '^collab runs for '; do
  kill -0 "$serve" 2>/dev/null || {
    cat "$work/serve.txt"
    serve=
    fail 'serve ended before it answered'
  }
  tries=$((tries + 1))
  [ "$tries" -lt 60 ] || fail 'serve did not answer in 30 s'
  sleep 0.5
done
(collab say 'release smoke') >/dev/null
(collab read) | grep -q 'release smoke' || fail 'read does not show what was said'
stop_serve serve

if [ -n "$package" ]; then
  (collab web serve) </dev/null >"$work/web.txt" 2>&1 &
  serve=$!
  tries=0
  until grep -Eq '^Pairing code: [0-9]{3} [0-9]{3}' "$work/web.txt"; do
    tries=$((tries + 1))
    if ! kill -0 "$serve" 2>/dev/null || [ "$tries" -ge 60 ]; then
      cat "$work/web.txt"
      fail 'web serve did not print a pairing code'
    fi
    sleep 0.5
  done
  address=$(grep -Eo 'http://127\.0\.0\.1:[0-9]+/' "$work/web.txt" | tail -n 1)
  [ -n "$address" ] || fail 'web serve did not print a loopback address'
  while read -r _hash asset; do
    case $asset in live.html) asset_url= ;; *) asset_url=$asset ;; esac
    curl -qfsS --noproxy '*' --max-time 5 "$address$asset_url" -o "$work/asset" || fail "cannot fetch $asset"
    # the server puts the project folder's name in the install manifest and
    # in the page's title and install name
    case $asset in
      assets/manifest.webmanifest)
        grep -q '"name":"repo · collab"' "$work/asset" && grep -q '"start_url":"/"' "$work/asset" || fail "wrong install manifest"
        continue
        ;;
      live.html)
        grep -q '<title>repo · collab</title>' "$work/asset" || fail 'wrong page title'
        sed 's/repo · collab/collab/' "$work/asset" >"$work/page"
        mv "$work/page" "$work/asset"
        ;;
    esac
    cmp -s "$package/$asset" "$work/asset" || fail "wrong bytes for $asset"
  done <"$package/SHA256SUMS"
  stop_serve 'web serve'
  # On Windows it is ended by force.
  case $(uname -s) in
    MINGW* | MSYS* | CYGWIN*) ;;
    *) [ "$ended" -eq 0 ] || fail "SIGTERM ended web serve with $ended" ;;
  esac
fi
echo "release smoke: $(collab --version) passed"
