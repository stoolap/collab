# MEMBERS=kite,moss: the group of another project, Green Fern, runs beside
# this one, and kite posts to it with `to` once the person has written to kite.
fern=$COLLAB_HOME/../green-fern
mkdir -p "$fern"
git -C "$fern" init -q
"$COLLAB" serve "$fern" > "$fern.log" 2>&1 &
serve=$!
trap 'kill "$serve" 2>/dev/null; wait "$serve" 2>/dev/null' EXIT
trap exit TERM INT HUP
fern=$(cd "$fern" && pwd -P)
sleep 8
[ -n "$BODY" ] || BODY='@moss The export now writes the `total` column last.\n\nPlease check that the importer reads the columns by name.'
STAY=70 MCP_MODE=--managed sh "$SHOTS/mcp.sh" kite post "{\"kind\":\"finding\",\"to\":\"$fern\",\"body\":\"$BODY\"}"
