#!/bin/sh
# mcp.sh NAME TOOL ARGS [TOOL ARGS ...]: NAME calls collab's tools in order,
# each ARGS a JSON object, e.g. mcp.sh ann post '{"kind":"say","body":"hi"}'.
# Runs in the shot's repo; waits up to a minute for collab to come up and
# tries again until the last call has its result. A `read` goes before every
# call, as post refuses a member with unread messages. STAY=N keeps NAME
# connected N seconds after its calls: its end is NAME leaving, which
# reopens the tasks it claimed.
name=$1
shift
init='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"shot","version":"1"}}}'
# with STAY, collab up first, so a try before it is does not wait STAY seconds
if [ -n "$STAY" ]; then
  for n in $(seq 1 60); do
    sleep 1
    printf '%s\n' "$init" | "$COLLAB" mcp --as "$name" 2>&1 | grep -q '"id":1,"result"' && break
  done
fi
for n in $(seq 1 60); do
  sleep 1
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
  } | "$COLLAB" mcp --as "$name" 2>&1)
  last=$(( $# + 1 ))
  echo "$out" | grep -q "\"id\":$last,\"result\"" && exit 0
done
echo "mcp.sh: $name's calls got no answer" >&2
exit 1
