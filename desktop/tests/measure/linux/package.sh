#!/bin/sh
# Run the extracted release package on a private X server and D-Bus session.
set -eu
here=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
package=$(CDPATH='' cd -- "$1" && pwd)
kind=$2 section=$3
case "$kind" in before|after) ;; *) exit 2 ;; esac
case "$section" in cpu|frames|foreground|sweep|drag|close|ui) ;; *) exit 2 ;; esac
if [ "$section" = close ]; then test "$kind" = after; fi
test -x "$package/usr/bin/collab-desktop"
test -x "$package/usr/lib/collab-desktop/collab"
case "$section" in
    foreground|sweep|drag|ui)
        case "${TRIAL_WEB_CLI:-}" in
            /*) test -x "$TRIAL_WEB_CLI" ;;
            *) echo 'Set TRIAL_WEB_CLI to the absolute path of a CLI with a Web package.' >&2; exit 2 ;;
        esac
        ;;
esac
mkdir -p "$4"
out=$(CDPATH='' cd -- "$4" && pwd)
. "$here/../local.sh"
measure_local_trial
ln -s "$package" "$trial/pkg"
mkdir -m700 "$trial/home" "$trial/runtime"
export HOME="$trial/home" COLLAB_HOME="$trial/data" XDG_RUNTIME_DIR="$trial/runtime"
export XDG_CONFIG_HOME="$HOME/config" XDG_DATA_HOME="$HOME/data" XDG_CACHE_HOME="$HOME/cache" XDG_STATE_HOME="$HOME/state"
export GIT_CONFIG_GLOBAL="$trial/gitconfig" GIT_CONFIG_NOSYSTEM=1 GIT_TERMINAL_PROMPT=0
git_local_env=$(git rev-parse --local-env-vars)
for name in $git_local_env; do unset "$name"; done
export USER=fixture LOGNAME=fixture TRIAL_SECTION="$section"
export COLLAB_NO_UPDATE=1 GTK_MODULES=gail:atk-bridge NO_AT_BRIDGE=0
export GDK_BACKEND=x11 WEBKIT_DISABLE_DMABUF_RENDERER=1 LIBGL_ALWAYS_SOFTWARE=1
unset COLLAB_MEMBER COLLAB_SOCK OPENAI_API_KEY ANTHROPIC_AUTH_TOKEN SSH_AUTH_SOCK
export COLLAB_OPENAI_TOKEN=fake ANTHROPIC_API_KEY=fake ANTHROPIC_BASE_URL=http://127.0.0.1:1
git config --global user.name Fixture
git config --global user.email fixture@example.invalid
timeout 325 xvfb-run -a -s '-screen 0 1180x850x24 -noreset -nolisten tcp' dbus-run-session -- sh -c '
    if [ -n "${OPENBOX_ROOT:-}" ]; then
        XDG_DATA_DIRS="$OPENBOX_ROOT/usr/share:/usr/share" LD_LIBRARY_PATH="$OPENBOX_ROOT/usr/lib/x86_64-linux-gnu" \
            "$OPENBOX_ROOT/usr/bin/openbox" --config-file "$1/openbox.xml" --sm-disable &
    else
        openbox --config-file "$1/openbox.xml" --sm-disable &
    fi
    wm=$!
    trap "kill $wm 2>/dev/null || :; wait $wm 2>/dev/null || :" EXIT
    sleep 1
    kill -0 "$wm" || exit 1
    /usr/bin/python3 -Bu "$1/probe.py" "$1" "$2" "$3" "$4" "$5"
' sh "$here" "$trial" "$out" "$kind" "$section"
