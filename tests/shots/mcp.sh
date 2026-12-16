#!/bin/sh
# mcp.sh NAME TOOL ARGS [TOOL ARGS ...]: NAME calls collab's tools in order,
# each ARGS a JSON object, e.g. mcp.sh ann post '{"kind":"say","body":"hi"}'.
# Runs in the shot's repo and has a minute to start making calls. A `read`
# goes before each call, as post refuses a member with unread messages.
# STAY=N waits for a connection before it sends the calls once. It keeps NAME
# connected N seconds afterwards, so its claimed tasks do not reopen early.
# MCP_MODE="--managed --ask" connects as a member that may call ask.
name=$1
shift
. "${SHOTS:-$(dirname "$0")}/wait.sh"
init='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"shot","version":"1"}}}'
mcp() {
  # shellcheck disable=SC2086
  shot_timeout "$1" "$COLLAB" mcp --as "$name" $MCP_MODE
}
shot_deadline 60
# with STAY, collab up first, so a try before it is does not wait STAY seconds
if [ -n "$STAY" ]; then
  until printf '%s\n' "$init" | mcp 5 2>&1 | grep -q '"id":1,"result"'; do
    shot_tick 'collab MCP' 1
  done
fi
while :; do
  shot_tick 'MCP call result' 1
  out=$({
    printf '%s\n' "$init" '{"jsonrpc":"2.0","method":"notifications/initialized"}'
    id=2
    while [ $# -ge 2 ]; do
      printf '{"jsonrpc":"2.0","id":%d,"method":"tools/call","params":{"name":"read","arguments":{}}}\n' $id
      printf '{"jsonrpc":"2.0","id":%d,"method":"tools/call","params":{"name":"%s","arguments":%s}}\n' $((id + 1)) "$1" "$2"
      id=$((id + 2))
      shift 2
    done
    sleep "${STAY:-1}"
  } | mcp "$(( ${STAY:-1} + 5 ))" 2>&1)
  last=$(( $# + 1 ))
  echo "$out" | grep -q "\"id\":$last,\"result\"" && exit 0
  [ -z "$STAY" ] || break
done
echo "mcp.sh: $name's calls got no answer" >&2
exit 1
