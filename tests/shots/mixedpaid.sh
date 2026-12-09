# ann adds and claims task 1 after its turn on its plan, and finishes it
# after its turn on the key (mixedpaid.txt), in one connection: its end
# is ann leaving, which would reopen the task before the done
call() { printf '{"jsonrpc":"2.0","id":%d,"method":"tools/call","params":{"name":"%s","arguments":%s}}\n' "$1" "$2" "$3"; }
sleep 16
{
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"shot","version":"1"}}}' \
    '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  call 2 read '{}'
  call 3 task '{"title":"Lexer: numbers","claim":true}'
  sleep 24
  call 4 read '{}'
  call 5 done '{"id":1,"note":"lexer","no_commit":true}'
  sleep 2
} | "$COLLAB" mcp --as ann > /dev/null 2>&1
