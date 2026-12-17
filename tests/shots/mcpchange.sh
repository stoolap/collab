# Start a managed member and list its tools without calling any of them.
. "$SHOTS/wait.sh"
shot_deadline 10
init='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"shot","version":"1"}}}'
while :; do
  reply=$({
    printf '%s\n' "$init" '{"jsonrpc":"2.0","method":"notifications/initialized"}' '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'
    sleep 1
  } | shot_timeout 3 "$COLLAB" mcp --as ann --managed 2>&1)
  if printf '%s\n' "$reply" | grep -q '"id":2,"result"'; then
    if printf '%s\n' "$reply" | grep -q 'fixture__'; then exit 1; fi
    exit 0
  fi
  shot_tick 'managed MCP member' 0.1
done
