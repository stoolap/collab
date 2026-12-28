#!/bin/sh
# Read tests/shots/PITFALLS.md before you write a scene: known traps of
# this script and Tern's observed behavior.
set -e
SHOTS=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$SHOTS/../.." && pwd)

usage() {
  cat <<'EOF'
Usage: tests/shots/run.sh SCENARIO [SCENARIO ...]

Pass a bare name (readme) from tests/shots/ or a path to a .txt file
(tests/shots/readme.txt). Requires tern and Python 3. Uses a fresh repository
and fake members for each scenario. Beside NAME.txt, optional NAME.sh sets it up,
NAME/ holds the fake member replies, and NAME.py serves fake OpenAI replies.

Environment:
  COLLAB           use a prebuilt executable instead of building debug
  CARGO_TARGET_DIR Cargo output directory (default: target/ in the project)
  OUT              output directory (default: shots/ in the project)
  MEMBERS          comma-separated member names (default: ann,bob)
  THEME            dark (default), light, or both
  UI               terminal for the terminal UI; otherwise use Tern
  REPO             fresh repository path under /tmp (default: random)
  PREPARE          1 runs NAME.sh before startup instead of in the background
  MODEL            model to pass to collab up
  MODE             permission mode to pass to collab up
  SHOTS_DELAY       seconds between fake member events (default: 0.3)
  SIZE             viewport in pixels (default: 1200x700)
  SCALE            image scale (default: 1)
  PERSON           user name in the scenario (default: robin)
  STOOLAP          Stoolap executable for PREPARE=1 (default: stoolap)
EOF
}

scenario_path() {
  case $1 in
    ''|-*) return 1 ;;
    /*.txt) path=$1 ;;
    *.txt) path=$PWD/$1 ;;
    */*) return 1 ;;
    *) path=$SHOTS/$1.txt ;;
  esac
  [ -f "$path" ] && [ -r "$path" ] && [ -s "$path" ] || return 1
  printf '%s\n' "$path"
}

if [ "$#" -eq 1 ] && [ "$1" = --help ]; then
  usage
  exit 0
fi
[ "$#" -gt 0 ] || { usage >&2; exit 2; }
for scenario do
  scenario_path "$scenario" >/dev/null || {
    printf 'run.sh: not a readable, nonempty .txt scenario or known name: %s\n' "$scenario" >&2
    usage >&2
    exit 2
  }
done
command -v tern >/dev/null || { echo 'run.sh: tern is required' >&2; exit 1; }
. "$SHOTS/wait.sh"

if [ -z "$COLLAB" ]; then
  target=${CARGO_TARGET_DIR:-target}
  case $target in /*) ;; *) target=$root/$target ;; esac
  # The tests' feature set: cargo reuses the binary `cargo nextest run`
  # built, not a second stoolap, libcollab and collab (~400 MB). The
  # failpoints do nothing unless a test sets them.
  (cd "$root" && cargo build -q --bin collab --features stoolap/test-failpoints --target-dir "$target")
  COLLAB=$target/debug/collab
else
  case $COLLAB in /*) ;; *) COLLAB=$PWD/$COLLAB ;; esac
fi
[ -f "$COLLAB" ] && [ -x "$COLLAB" ] || {
  printf 'run.sh: not an executable collab binary: %s\n' "$COLLAB" >&2
  exit 1
}

out=${OUT:-$root/shots}
members=${MEMBERS:-ann,bob}
cleanup() {
  rm -f "$tmp/scene.live"
  for pid in "$shot" "$serve"; do
    [ -n "$pid" ] || continue
    kill "$pid" 2>/dev/null || :
    wait "$pid" 2>/dev/null || :
  done
  # A pane may be collecting its children after Tern has already exited.
  for n in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15; do
    [ -e "$tmp/scene.active" ] || break
    sleep 0.2
  done
  rm -rf "$tmp" "$repo"
}
for scenario do
  scenario=$(scenario_path "$scenario")
  name=$(basename "$scenario" .txt)
  dir=$(cd "$(dirname "$scenario")" && pwd)
  tmp=$(mktemp -d)
  repo=$tmp/repo
  [ -n "$REPO" ] && repo=/tmp/$REPO
  # it is removed at the end: one that is there already is not the shot's
  if [ -e "$repo" ]; then echo "run.sh: $repo is there already" >&2; exit 1; fi
  # a failed shot leaves no repo behind
  shot= serve=
  trap cleanup EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM
  trap 'exit 129' HUP
  mkdir -p "$repo"
  git -C "$repo" init -q
  echo hello > "$repo/a.txt"
  git -C "$repo" add a.txt
  # kept in the repo: tern's bare environment finds no identity of the
  # person, and collab would ask for one before the scene
  git -C "$repo" config user.name shot
  git -C "$repo" config user.email shot@example.invalid
  git -C "$repo" commit -q -m init
  setup=
  # tern's run gives the command a bare environment: what it needs goes in by name
  # the shot's data and socket stay in its own collab home, removed with it
  home="HOME='$tmp' COLLAB_HOME='$tmp/home'"
  if [ -f "$dir/$name.sh" ]; then
    : > "$tmp/scene.live"
    setup="python3 -I '$SHOTS/scene.py' '$tmp/scene.live' '$dir/$name.sh' '${PREPARE:-0}' "
  fi
  plays=
  [ -d "$dir/$name" ] && plays="SHOTS_PLAYS='$dir/$name' SHOTS_DELAY='${SHOTS_DELAY:-0.3}' "
  # NAME.py: a fake Responses service on 127.0.0.1, which writes its port
  # to a file; OpenAI members' requests go there with a fake token
  openai=
  if [ -f "$dir/$name.py" ]; then
    python3 -I "$dir/$name.py" "$tmp/port" &
    serve=$!
    shot_deadline 10
    while [ ! -s "$tmp/port" ]; do
      kill -0 "$serve" 2>/dev/null || { echo 'run.sh: fake server exited before publishing its port' >&2; exit 1; }
      shot_tick 'fake server port' 0.1
    done
    openai="COLLAB_OPENAI_URL=http://127.0.0.1:$(cat "$tmp/port")/v1 COLLAB_OPENAI_TOKEN=fake "
  fi
  # COLLAB_TSP=0 keeps collab off tern's own screen, in its terminal
  ui=
  [ "$UI" = terminal ] && ui="COLLAB_TSP=0 "
  # $PERSON names the person in place of the login name (the README's shots:
  # PERSON=you); the scenes write to @robin
  person="USER='${PERSON:-robin}' "
  env="PATH='$SHOTS/bin':\$PATH SHOTS='$SHOTS' COLLAB='$COLLAB' STOOLAP='${STOOLAP:-stoolap}' ${person}${plays}$openai$ui$home"
  up="'$COLLAB' up --members $members${MODEL:+ --model $MODEL}${MODE:+ --permission-mode $MODE}"
  {
    echo ready
    echo "run \"cd '$repo' && $env $setup$up\""
    echo "move 100 100"
    while IFS= read -r line; do
      case $line in
        # Headless waits advance app time. Give collab N rounds of input
        # and 3 s waits so the screen can follow the hub between inputs.
        "settle "*)
          for i in $(seq 1 "${line#settle }"); do
            printf '%s\n' 'type "a"' 'wait 3000' 'key BackSpace' 'wait 3000'
          done
          ;;
        # relaunch: /quit, then collab up again on the same home and repo,
        # as a restart does (a headless /restart keeps the old frame)
        relaunch) printf '%s\n' 'type "/quit"' 'key Return' 'finished' "run \"cd '$repo' && $env $up\"" ;;
        *) printf '%s\n' "$line" ;;
      esac
    done < "$dir/$name.txt"
  } > "$tmp/$name.txt"
  tern shot "$tmp/$name.txt" --out "$out" --size "${SIZE:-1200x700}" --scale "${SCALE:-1}" --theme "${THEME:-dark}" &
  shot=$!
  status=0
  wait "$shot" || status=$?
  shot=
  if [ "${PREPARE:-0}" = 1 ] && [ -n "$setup" ]; then
    # Tern can take a screenshot of an error and still exit successfully.
    if [ -f "$tmp/scene.ready" ]; then
      read -r prepared < "$tmp/scene.ready"
      if [ "$prepared" -ne 0 ]; then
        printf 'run.sh: %s setup exited with status %s\n' "$name" "$prepared" >&2
        exit "$prepared"
      fi
    elif [ "$status" -eq 0 ]; then
      printf 'run.sh: %s setup did not finish\n' "$name" >&2
      exit 1
    fi
  fi
  [ "$status" -eq 0 ] || exit "$status"
  if [ "$UI" != terminal ]; then
    for log in "$tmp/home"/*/*/collab.log; do
      [ -f "$log" ] || continue
      # Match the error lines from log_terminal_error in src/app/tsp.rs.
      if grep -E '^[0-9]{2}:[0-9]{2}:[0-9]{2} Tern (protocol|stylesheet) error: frame=' "$log" >&2; then
        printf 'run.sh: %s logged a Tern error\n' "$name" >&2
        exit 1
      else
        status=$?
        [ "$status" -eq 1 ] || exit "$status"
      fi
    done
  fi
  cleanup
  trap - EXIT INT TERM HUP
done
