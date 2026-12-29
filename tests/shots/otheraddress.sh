# ann's env file names another API address before ann first starts; the
# fake Claude Code sends nothing there. Then ann adds, claims and finishes
# task 1 around its later turns, in one connection (as mixedpaid.sh).
call() { printf '{"jsonrpc":"2.0","id":%d,"method":"tools/call","params":{"name":"%s","arguments":%s}}\n' "$1" "$2" "$3"; }
. "$SHOTS/wait.sh"
shot_deadline 60
while [ -z "$(find "$COLLAB_HOME" -name db 2>/dev/null)" ]; do shot_tick 'the group data' 0.1; done
data=$(dirname "$(find "$COLLAB_HOME" -name db | head -1)")
mkdir -p "$data/env"
echo 'ANTHROPIC_BASE_URL=https://api.site.test' > "$data/env/ann"
sleep 16
{
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"shot","version":"1"}}}' \
    '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  call 2 read '{}'
  call 3 task '{"title":"Lexer: numbers","claim":true}'
  sleep 24
  call 4 read '{}'
  call 5 done '{"id":1,"note":"lexer","no_commit":true}'
  sleep 40
} | "$COLLAB" mcp --as ann > /dev/null 2>&1
