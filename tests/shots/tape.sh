# the group moves tasks along in real time: bob works on task 1, ann sends
# it back, bob fixes it and ann approves it; bob holds task 2 meanwhile
# collab up first
STAY=1 sh "$SHOTS/mcp.sh" bob read '{}'
init='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"shot","version":"1"}}}'
# NAME's calls, a read before each, "sleep N" between them
calls() {
  printf '%s\n' "$init" '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  id=2
  while [ $# -ge 1 ]; do
    case $1 in
      sleep) sleep "$2" ;;
      *)
        printf '{"jsonrpc":"2.0","id":%d,"method":"tools/call","params":{"name":"read","arguments":{}}}\n' $id
        printf '{"jsonrpc":"2.0","id":%d,"method":"tools/call","params":{"name":"%s","arguments":%s}}\n' $((id + 1)) "$1" "$2"
        id=$((id + 2))
        ;;
    esac
    shift 2
  done
}
calls task '{"title":"Lexer: numbers"}' task '{"title":"Parser: tabs"}' claim '{"id":1}' claim '{"id":2}' \
  sleep 4 done '{"id":1,"note":"numbers lexed"}' sleep 5 done '{"id":1,"note":"exponents too"}' sleep 40 |
  "$COLLAB" mcp --as bob >/dev/null 2>&1 &
calls sleep 6 review '{"id":1,"approve":false,"note":"no exponents","findings":["lexer.rs:9: 1e5 is not a number"]}' \
  sleep 6 review '{"id":1,"approve":true,"note":"ok"}' sleep 30 |
  "$COLLAB" mcp --as ann >/dev/null 2>&1
