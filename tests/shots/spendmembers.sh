# A closed group's six members and their previous turns. No member runs.
set -eu
: "${STOOLAP:=stoolap}"
mkdir -p "$COLLAB_HOME"
cat > "$COLLAB_HOME/codex-models.json" <<'EOF'
[{"slug":"gpt-6.2-astra","display_name":"Astra","window":272000},{"slug":"gpt-6.2-sol","display_name":"Sol","window":500000}]
EOF
"$COLLAB" serve . >/dev/null 2>&1 &
server=$!
trap 'kill "$server" 2>/dev/null || :' EXIT
. "$SHOTS/wait.sh"
shot_deadline 60
while ! test -S "$(find "$COLLAB_HOME" -name sock -print -quit)"; do
    kill -0 "$server"
    shot_tick 'collab socket' 0.05
done
kill "$server"
wait "$server" || :
trap - EXIT
db=$(find "$COLLAB_HOME" -name db -print -quit)
cat > "${db%/db}/models" <<'EOF'
aspen openai/gpt-6.2-astra -
lark openai/gpt-6.2-sol -
pine openai/gpt-6.2-sol -
EOF
"$STOOLAP" --agent -d "file://$db" >/dev/null <<'EOF'
INSERT INTO turns (name, cost, context) VALUES ('claude', 271.88, 39200), ('maple', 207.79, 90600), ('moss', 70.35, 0), ('aspen', 90.29, 122300);
INSERT INTO sessions (name, session) VALUES ('aspen', 'fixture-aspen'), ('lark', 'fixture-lark'), ('pine', 'fixture-pine');
INSERT INTO openai_requests (name, session, turn, seq, kind, model, input, cached, output, reasoning, status, tries, ms) VALUES
('aspen', 'fixture-aspen', 1, 1, 'turn', 'gpt-6.2-astra', 96300, 87500, 26000, 0, 200, 1, 12),
('lark', 'fixture-lark', 1, 1, 'compact', 'gpt-6.2-sol', 85000, 84000, 1000, 0, 200, 1, 10),
('pine', 'fixture-pine', 1, 1, 'turn', 'gpt-6.2-sol', 41800, 40000, 500, 0, 200, 1, 10);
EOF
