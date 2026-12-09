#!/bin/sh
# run.sh SCENARIO... : shoots collab's tern screen headless, each scenario in
# a fresh repo with the members ann and bob ($MEMBERS changes them), into
# shots/<scenario>/ ($OUT changes it), out of target/ so a cargo clean or a
# restart's cleanup leaves them, in the dark theme
# ($THEME=light for the light one). Builds the release binary first.
# $UI=terminal shoots the terminal UI in tern's terminal instead; $REPO
# (acme/parser) puts the repo at /tmp/$REPO, which tern's footer shows
# without the temp directory's random name. $PREPARE=1 runs NAME.sh before
# startup instead of in the background. $MODEL puts the group on that
# model (collab up --model), $MODE in that permission mode.
#
# A scenario is tests/shots/NAME.txt: tern scenario commands that start once
# collab is up. Beside it, if present:
#   NAME.sh    runs in the background in the repo as collab starts; it calls
#              mcp.sh ($SHOTS/mcp.sh) to have members post, add tasks, vote
#   NAME/      holds MEMBER.jsonl, the stream-json events that member's fake
#              claude plays (bin/claude), $SHOTS_DELAY seconds apart (0.3;
#              2 shows the calls' times, the scenario's waits then longer);
#              MEMBER.next.jsonl, its reply to the next message it is sent
# `settle N` in a scenario gives collab N rounds of 3 s to catch up: headless
# waits are app time, and the screen follows the hub only between inputs.
# Shots are 1200x700 unless $SIZE overrides it: clicks use that size. They
# are taken at scale 1, a quarter of the pixels (and of the tokens a member
# reading one spends) of 2; $SCALE=2 sharpens a done shot for the person.
# $COLLAB can name a prebuilt binary for a before/after comparison.
set -e
SHOTS=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$SHOTS/../.." && pwd)
if [ -z "$COLLAB" ]; then
  (cd "$root" && cargo build --release -q)
  COLLAB=$root/target/release/collab
fi
out=${OUT:-$root/shots}
members=${MEMBERS:-ann,bob}
for scenario in "$@"; do
  name=$(basename "$scenario" .txt)
  dir=$(cd "$(dirname "$scenario")" && pwd)
  tmp=$(mktemp -d)
  repo=$tmp/repo
  [ -n "$REPO" ] && repo=/tmp/$REPO
  # it is removed at the end: one that is there already is not the shot's
  if [ -e "$repo" ]; then echo "run.sh: $repo is there already" >&2; exit 1; fi
  # a failed shot leaves no repo behind
  trap 'rm -rf "$tmp" "$repo"' EXIT
  mkdir -p "$repo"
  git -C "$repo" init -q
  echo hello > "$repo/a.txt"
  git -C "$repo" add a.txt
  git -C "$repo" -c user.name=shot -c user.email=shot@example.invalid commit -q -m init
  setup=
  # tern's run gives the command a bare environment: what it needs goes in by name
  # the shot's data and socket stay in its own collab home, removed with it
  home="COLLAB_HOME='$tmp/home'"
  if [ -f "$dir/$name.sh" ]; then
    if [ "${PREPARE:-0}" = 1 ]; then
      (cd "$repo" && SHOTS="$SHOTS" COLLAB="$COLLAB" COLLAB_HOME="$tmp/home" STOOLAP="${STOOLAP:-stoolap}" sh "$dir/$name.sh")
    else
      setup="(SHOTS='$SHOTS' COLLAB='$COLLAB' $home sh '$dir/$name.sh' &); "
    fi
  fi
  plays=
  [ -d "$dir/$name" ] && plays="SHOTS_PLAYS='$dir/$name' SHOTS_DELAY='${SHOTS_DELAY:-0.3}' "
  # NAME.py: a fake Responses service on 127.0.0.1, which writes its port
  # to a file; OpenAI members' requests go there with a fake token
  openai=
  if [ -f "$dir/$name.py" ]; then
    python3 -I "$dir/$name.py" "$tmp/port" &
    serve=$!
    # the loop's end kills it first: set -e must not end the trap there (task 969)
    trap 'kill $serve 2>/dev/null || :; rm -rf "$tmp" "$repo"' EXIT
    while [ ! -s "$tmp/port" ]; do sleep 0.1; done
    openai="COLLAB_OPENAI_URL=http://127.0.0.1:$(cat "$tmp/port")/v1 COLLAB_OPENAI_TOKEN=fake "
  fi
  # COLLAB_TSP=0 keeps collab off tern's own screen, in its terminal
  ui=
  [ "$UI" = terminal ] && ui="COLLAB_TSP=0 "
  # $PERSON names the person in place of the login name (the README's shots:
  # PERSON=you); scenes that write to @semih leave it unset
  person=
  [ -n "$PERSON" ] && person="USER='$PERSON' "
  up="PATH='$SHOTS/bin':\$PATH ${person}${plays}$openai$ui$home '$COLLAB' up --members $members${MODEL:+ --model $MODEL}${MODE:+ --permission-mode $MODE}"
  {
    echo ready
    echo "run \"cd '$repo' && $setup$up\""
    echo "move 100 100"
    while IFS= read -r line; do
      case $line in
        "settle "*)
          for i in $(seq 1 "${line#settle }"); do
            printf '%s\n' 'type "a"' 'wait 3000' 'key BackSpace' 'wait 3000'
          done
          ;;
        # relaunch: /quit, then collab up again on the same home and repo,
        # as a restart does (a headless /restart keeps the old frame)
        relaunch) printf '%s\n' 'type "/quit"' 'key Return' 'finished' "run \"cd '$repo' && $up\"" ;;
        *) printf '%s\n' "$line" ;;
      esac
    done < "$dir/$name.txt"
  } > "$tmp/$name.txt"
  tern shot "$tmp/$name.txt" --out "$out" --size "${SIZE:-1200x700}" --scale "${SCALE:-1}" --theme "${THEME:-dark}"
  [ -n "$openai" ] && kill $serve
  rm -rf "$tmp" "$repo"
done
