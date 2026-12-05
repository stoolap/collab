# the group's measurements: each merge's group cost, falling after a
# saving, and what two tasks cost their owner
STAY=30 sh "$SHOTS/mcp.sh" ann task '{"title":"Lexer: numbers"}' task '{"title":"Lexer: strings"}' \
  task '{"title":"Parser: tabs"}' task '{"title":"Parser: errors"}' task '{"title":"Docs"}' \
  metric '{"task":1,"name":"group cost","value":6.8,"unit":"$"}' \
  metric '{"task":2,"name":"group cost","value":7.4,"unit":"$"}' \
  metric '{"task":3,"name":"group cost","value":5.1,"unit":"$"}' \
  metric '{"task":4,"name":"group cost","value":4.2,"unit":"$"}' \
  metric '{"task":5,"name":"group cost","value":3.9,"unit":"$"}' \
  metric '{"task":4,"name":"cost","value":1.9,"unit":"$"}' \
  metric '{"task":5,"name":"cost","value":1.6,"unit":"$"}'
