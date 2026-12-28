#!/bin/sh
# tui.sh STEPS [SHOTS_SCENARIO] : drives the live terminal UI headless in tmux,
# in a throwaway repo with the members ann and bob ($MEMBERS changes them)
# played by tests/shots/bin/claude, and writes each screen it is told to into
# $OUT (tui-shots/), as text (NAME.txt) and with its colours (NAME.ansi, for
# `cat` or `less -R`). Builds the debug binary first. With SHOTS_SCENARIO (a
# name in tests/shots), its NAME.sh and NAME/ plays run as in run.sh.
#
# STEPS is a file, a step a line:
#   keys K...     tmux send-keys names: Enter, Escape, Up, C-o, "hello"
#   type TEXT     the text as it is
#   click COL ROW a left click at that cell, 0-based, as the terminal sends it
#   scroll up|down COL ROW  a wheel step at that cell
#   wait SECS     let the app catch up
#   shot NAME     the screen as it is now
# The screen is $WIDTH x $HEIGHT (110x32).
set -e
root=$(cd "$(dirname "$0")/.." && pwd)
SHOTS=$root/tests/shots
target=${CARGO_TARGET_DIR:-target}
case $target in /*) ;; *) target=$root/$target ;; esac
# The tests' feature set, as in tests/shots/run.sh: no second build.
(cd "$root" && cargo build -q --bin collab --features stoolap/test-failpoints --target-dir "$target")
COLLAB=$target/debug/collab
steps=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
out=${OUT:-$root/tui-shots}
mkdir -p "$out"
tmp=$(mktemp -d)
session=collab-tui-$$
trap 'tmux kill-session -t "$session" 2>/dev/null; rm -rf "$tmp"' EXIT
repo=$tmp/repo
mkdir "$repo"
git -C "$repo" init -q
echo hello > "$repo/a.txt"
git -C "$repo" add a.txt
git -C "$repo" -c user.name=shot -c user.email=shot@example.invalid commit -q -m init
env="HOME='$tmp' COLLAB_HOME='$tmp/home' PATH='$SHOTS/bin':\$PATH TERM=xterm-256color TERM_PROGRAM="
setup=
if [ -n "$2" ]; then
  [ -f "$SHOTS/$2.sh" ] && setup="(SHOTS='$SHOTS' COLLAB='$COLLAB' HOME='$tmp' COLLAB_HOME='$tmp/home' sh '$SHOTS/$2.sh' &); "
  [ -d "$SHOTS/$2" ] && env="$env SHOTS_PLAYS='$SHOTS/$2' SHOTS_DELAY='${SHOTS_DELAY:-0.3}'"
fi
tmux new-session -d -s "$session" -x "${WIDTH:-110}" -y "${HEIGHT:-32}" \
  "unset COLLAB_MEMBER; cd '$repo' && ${setup}env $env '$COLLAB' up --members ${MEMBERS:-ann,bob}; sleep 600"
sleep 2
# a mouse event as xterm's SGR mode writes it, 1-based
mouse() { tmux send-keys -t "$session" -l "$(printf '\033[<%s;%s;%sM' "$1" $(($2 + 1)) $(($3 + 1)))"; }
while IFS= read -r line; do
  set -- $line
  case $1 in
    keys) shift; tmux send-keys -t "$session" "$@" ;;
    type) tmux send-keys -t "$session" -l "${line#type }" ;;
    click)
      mouse 0 "$2" "$3"
      tmux send-keys -t "$session" -l "$(printf '\033[<0;%s;%sm' $(($2 + 1)) $(($3 + 1)))"
      ;;
    scroll) mouse "$([ "$2" = up ] && echo 64 || echo 65)" "$3" "$4" ;;
    wait) sleep "$2" ;;
    shot)
      sleep 0.3
      tmux capture-pane -t "$session" -p > "$out/$2.txt"
      tmux capture-pane -t "$session" -p -e > "$out/$2.ansi"
      echo "$out/$2.txt"
      ;;
    ''|'#'*) ;;
    *) echo "tui.sh: unknown step: $line" >&2; exit 1 ;;
  esac
done < "$steps"
