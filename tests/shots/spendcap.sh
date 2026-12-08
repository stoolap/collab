# more merges than the Spend sheet's cost line shows (task 1002): 130
# tasks, each merge's group cost falling from $9 to $2.5, ten at a time
for k in $(seq 0 12); do
  set --
  for i in $(seq $((k * 10 + 1)) $((k * 10 + 10))); do
    set -- "$@" task "{\"title\":\"Task $i\"}" metric "{\"task\":$i,\"name\":\"group cost\",\"value\":$(echo "scale=2; 9 - $i / 20" | bc),\"unit\":\"\$\"}"
  done
  sh "$SHOTS/mcp.sh" ann "$@"
done
